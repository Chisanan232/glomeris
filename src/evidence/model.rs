//! Evidence domain model (HORO-948).
//!
//! These types describe *what a detector observed about a resource*, never
//! *what should be done about it* — that judgment belongs to the policy
//! layer landing in a later ticket. Nothing here is `Deserialize`: these
//! are internal correlation/discovery types, not the LLM-facing shape a
//! future ticket will define separately.

use std::fmt;
use std::path::PathBuf;
use std::time::SystemTime;

use super::docker::DockerLifecycle;
use super::probe::{ProbeOutcome, ProbeReason};
use crate::detectors::DetectorId;

/// The kind of on-disk/tool-owned resource a detector found.
///
/// `Unknown` is a deliberate fail-closed sink: a resource that cannot be
/// classified into one of the known kinds carries a kind that the future
/// policy layer maps to `PROTECTED` unconditionally, rather than falling
/// through to some default treated as safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    ManagedGenerated,
    XcodeDerivedData,
    HomebrewCache,
    CargoTargetDir,
    CargoRegistryCache,
    NodeModules,
    NodePackageManagerCache,
    DockerBuildCache,
    /// One image held by the Docker daemon (HORO-1544).
    ///
    /// Replaces the former `DockerImageCache`, which collapsed images,
    /// containers and volumes into one kind and therefore had to be refused
    /// wholesale — see [`crate::evidence::docker`] for why one kind could
    /// not be made safe. An image is usually a registry copy and sometimes
    /// was built here and exists nowhere else, and nothing observable
    /// distinguishes the two, so this kind carries
    /// [`Regenerability::Unknown`] and policy sends it to `ASK`.
    DockerImage,
    /// One container, running or stopped (HORO-1544).
    ///
    /// A container's writable layer is created by running it and is not
    /// reproduced by recreating the container, so this kind is
    /// [`Regenerability::NotRegenerable`]: a stopped container is inactive,
    /// which is a different claim from disposable.
    DockerContainer,
    /// One Docker volume, named or anonymous (HORO-1544).
    ///
    /// The kind that inherits the unconditional `PROTECTED` refusal the
    /// former `DockerImageCache` carried — a volume is where a developer's
    /// local database keeps its data, and it is the one Docker object whose
    /// contents no tool can regenerate. See
    /// [`crate::policy::protected::protected_reason`].
    DockerVolume,
    /// `pip`'s HTTP/wheel download cache, as reported by `pip cache dir`.
    PipCache,
    /// `uv`'s cache, as reported by `uv cache dir`.
    UvCache,
    /// Go's compiled-object build cache (`go env GOCACHE`).
    GoBuildCache,
    /// Go's downloaded module cache (`go env GOMODCACHE`). Refetchable from
    /// the module proxy, but note that its contents are written read-only,
    /// which is why cleanup is `go clean -modcache`'s job rather than a
    /// directory removal — see [`NativeCleanup`].
    GoModuleCache,
    /// Gradle's shared cache directory — `$GRADLE_USER_HOME/caches`, NOT
    /// `$GRADLE_USER_HOME` itself, which also holds `gradle.properties`
    /// (commonly containing signing keys and repository credentials) and
    /// `init.d` scripts.
    GradleCache,
    /// The Maven local repository (`~/.m2/repository` by default).
    ///
    /// Deliberately NOT modelled as a disposable cache (HORO-1543). A local
    /// repository is where `mvn install` puts locally built artifacts, so it
    /// can hold the only copy of something no remote registry has. Nothing
    /// observable from the directory alone distinguishes that from a
    /// re-downloadable dependency, so evidence for this kind carries
    /// [`Regenerability::Unknown`] and policy sends it to `ASK`.
    MavenLocalRepository,
    /// Swift Package Manager's shared cache of fetched package
    /// dependencies (`~/Library/Caches/org.swift.swiftpm`). Distinct from
    /// [`Self::XcodeDerivedData`]: this is SwiftPM's own, used by
    /// `swift build` with no Xcode involved.
    SwiftPackageManagerCache,
    /// A per-project SwiftPM `.build` directory.
    SwiftPackageManagerBuildDir,
    /// A source-pinned, ownership-core-produced Cargo library generation.
    /// Ordinary Cargo target directories remain a separate resource kind.
    ManagedCargoLibrary,
    /// Fail-closed sink: a resource kind that cannot be classified. Policy
    /// (later ticket) maps this to PROTECTED unconditionally.
    Unknown,
}

impl ResourceKind {
    /// Kinds whose path authority comes from a validated core enrollment and
    /// therefore require the managed retirement barrier at execution time.
    pub fn is_managed_resource(&self) -> bool {
        matches!(self, Self::ManagedGenerated | Self::ManagedCargoLibrary)
    }

    /// Tool that owns/manages this resource, for display and future policy
    /// use.
    pub fn owning_tool(&self) -> OwningTool {
        match self {
            ResourceKind::XcodeDerivedData => OwningTool::Xcode,
            ResourceKind::HomebrewCache => OwningTool::Homebrew,
            ResourceKind::CargoTargetDir | ResourceKind::CargoRegistryCache => OwningTool::Cargo,
            ResourceKind::NodeModules | ResourceKind::NodePackageManagerCache => OwningTool::Npm,
            ResourceKind::DockerBuildCache
            | ResourceKind::DockerImage
            | ResourceKind::DockerContainer
            | ResourceKind::DockerVolume => OwningTool::Docker,
            ResourceKind::PipCache => OwningTool::Pip,
            ResourceKind::UvCache => OwningTool::Uv,
            ResourceKind::GoBuildCache | ResourceKind::GoModuleCache => OwningTool::Go,
            ResourceKind::GradleCache => OwningTool::Gradle,
            ResourceKind::MavenLocalRepository => OwningTool::Maven,
            ResourceKind::SwiftPackageManagerCache | ResourceKind::SwiftPackageManagerBuildDir => {
                OwningTool::SwiftPm
            }
            ResourceKind::ManagedGenerated | ResourceKind::Unknown => OwningTool::None,
            ResourceKind::ManagedCargoLibrary => OwningTool::None,
        }
    }

    /// Static, per-kind regenerability. This is a property of the *kind*,
    /// not of any single observed instance.
    pub fn regenerability(&self) -> Regenerability {
        match self {
            ResourceKind::ManagedGenerated
            | ResourceKind::ManagedCargoLibrary
            | ResourceKind::XcodeDerivedData => Regenerability::RegenerableByRebuild,
            ResourceKind::HomebrewCache => Regenerability::RegenerableByTool,
            ResourceKind::CargoTargetDir => Regenerability::RegenerableByRebuild,
            ResourceKind::CargoRegistryCache => Regenerability::RegenerableByTool,
            ResourceKind::NodeModules => Regenerability::RegenerableByRebuild,
            ResourceKind::NodePackageManagerCache => Regenerability::RegenerableByTool,
            ResourceKind::DockerBuildCache => Regenerability::RegenerableByTool,
            // Not RegenerableByTool: an image built here may exist in no
            // registry, and nothing observable says which it is. The same
            // argument as `MavenLocalRepository` above.
            ResourceKind::DockerImage => Regenerability::Unknown,
            // A container's writable layer comes from having run it, not
            // from recreating it.
            ResourceKind::DockerContainer => Regenerability::NotRegenerable,
            ResourceKind::DockerVolume => Regenerability::NotRegenerable,
            ResourceKind::PipCache => Regenerability::RegenerableByTool,
            ResourceKind::UvCache => Regenerability::RegenerableByTool,
            ResourceKind::GoBuildCache => Regenerability::RegenerableByRebuild,
            ResourceKind::GoModuleCache => Regenerability::RegenerableByTool,
            ResourceKind::GradleCache => Regenerability::RegenerableByTool,
            // Not RegenerableByTool: `mvn install` writes locally built
            // artifacts here, and no remote registry is guaranteed to have
            // them. See the variant's own doc comment.
            ResourceKind::MavenLocalRepository => Regenerability::Unknown,
            ResourceKind::SwiftPackageManagerCache => Regenerability::RegenerableByTool,
            ResourceKind::SwiftPackageManagerBuildDir => Regenerability::RegenerableByRebuild,
            ResourceKind::Unknown => Regenerability::Unknown,
        }
    }

    /// Evidence fields required for an [`Evidence`] of this kind to be
    /// considered [`Completeness::Complete`]. This is the single source of
    /// truth [`Evidence::completeness`] checks against — extend this list,
    /// not the completeness logic, when a kind needs more evidence.
    ///
    /// `ToolLiveness` is only required for kinds whose owning tool has a
    /// real running-process signal to observe (Xcode.app, the Docker
    /// daemon). For every other tool — `Cargo`/`Npm`/`Pnpm`/`Yarn`/
    /// `Homebrew`, and the `Pip`/`Uv`/`Go`/`Gradle`/`Maven`/`SwiftPm` group
    /// added by HORO-1543 — `tool_liveness`
    /// is structurally always `Unavailable(ToolNotRunning)` — see
    /// [`crate::evidence::correlate::SystemToolLivenessProbe`]
    /// — so requiring it here would make [`Completeness::Complete`]
    /// permanently unreachable for those kinds.
    pub fn required_evidence(&self) -> &'static [EvidenceField] {
        const WITHOUT_TOOL_LIVENESS: &[EvidenceField] = &[
            EvidenceField::LogicalBytes,
            EvidenceField::ReclaimableBytes,
            EvidenceField::LastModified,
            EvidenceField::OpenByProcess,
            EvidenceField::ProcessCwdMatch,
            EvidenceField::GitState,
        ];
        // HORO-1825 §5: `ExecutableDependency` is required for the four
        // kinds whose disposable cache can hide a next-invocation
        // executable dependency (the HORO-1822 incident's own shape).
        // Every other Path-locator kind still runs the probe (a positive
        // match is PROTECTED regardless), but its failure does not block
        // their completeness — they are download caches, documented as
        // INFERRED risk only.
        const WITHOUT_TOOL_LIVENESS_EXEC_DEP: &[EvidenceField] = &[
            EvidenceField::LogicalBytes,
            EvidenceField::ReclaimableBytes,
            EvidenceField::LastModified,
            EvidenceField::OpenByProcess,
            EvidenceField::ProcessCwdMatch,
            EvidenceField::GitState,
            EvidenceField::ExecutableDependency,
        ];
        const WITH_TOOL_LIVENESS_EXEC_DEP: &[EvidenceField] = &[
            EvidenceField::LogicalBytes,
            EvidenceField::ReclaimableBytes,
            EvidenceField::LastModified,
            EvidenceField::OpenByProcess,
            EvidenceField::ProcessCwdMatch,
            EvidenceField::GitState,
            EvidenceField::ToolLiveness,
            EvidenceField::ExecutableDependency,
        ];
        // HORO-1824 §5: the one kind (CargoTargetDir) that also requires
        // `TargetOwnership` — split out from `WITHOUT_TOOL_LIVENESS_EXEC_DEP`
        // so NodeModules/SwiftPackageManagerBuildDir, which have no Cargo
        // target-dir concept, are not forced to resolve one.
        const CARGO_TARGET_DIR_FIELDS: &[EvidenceField] = &[
            EvidenceField::LogicalBytes,
            EvidenceField::ReclaimableBytes,
            EvidenceField::LastModified,
            EvidenceField::OpenByProcess,
            EvidenceField::ProcessCwdMatch,
            EvidenceField::GitState,
            EvidenceField::ExecutableDependency,
            EvidenceField::TargetOwnership,
        ];
        /// The three path probes are *inapplicable* to a Docker object, not
        /// merely unobserved: a [`ResourceLocator::Tool`] resource has no
        /// path for `lsof` or `git` to be pointed at, so
        /// [`crate::evidence::correlate::DefaultEvidenceCollector`] reports
        /// them `Unavailable(NotAttempted)` by construction.
        ///
        /// Requiring them anyway is what made every Docker resource
        /// permanently [`Completeness::Failed`] before HORO-1544 — which
        /// sounds conservative and is the opposite: `classify` returns at
        /// the completeness gate, so the active-use step that reads a
        /// running container's lifecycle was never reached. A kind whose
        /// evidence can never be complete cannot be reasoned about at all.
        const DOCKER_OBJECT: &[EvidenceField] = &[
            EvidenceField::LogicalBytes,
            EvidenceField::ReclaimableBytes,
            EvidenceField::LastModified,
            EvidenceField::ToolLiveness,
        ];
        match self {
            ResourceKind::XcodeDerivedData => WITH_TOOL_LIVENESS_EXEC_DEP,
            ResourceKind::DockerBuildCache
            | ResourceKind::DockerImage
            | ResourceKind::DockerContainer
            | ResourceKind::DockerVolume => DOCKER_OBJECT,
            ResourceKind::CargoTargetDir => CARGO_TARGET_DIR_FIELDS,
            ResourceKind::ManagedGenerated
            | ResourceKind::NodeModules
            | ResourceKind::SwiftPackageManagerBuildDir => WITHOUT_TOOL_LIVENESS_EXEC_DEP,
            ResourceKind::HomebrewCache
            | ResourceKind::CargoRegistryCache
            | ResourceKind::NodePackageManagerCache
            | ResourceKind::PipCache
            | ResourceKind::UvCache
            | ResourceKind::GoBuildCache
            | ResourceKind::GoModuleCache
            | ResourceKind::GradleCache
            | ResourceKind::MavenLocalRepository
            | ResourceKind::SwiftPackageManagerCache
            | ResourceKind::ManagedCargoLibrary
            | ResourceKind::Unknown => WITHOUT_TOOL_LIVENESS,
        }
    }

    /// The four kinds for which [`EvidenceField::ExecutableDependency`] is
    /// *required* (HORO-1825 §5) — i.e. an executable-bearing disposable
    /// build/dependency cache. Every other `Path`-locator kind still runs
    /// the probe (a positive match is PROTECTED regardless, via `classify`
    /// step 2b), but `unresolved` findings on it never veto.
    pub fn is_executable_bearing(&self) -> bool {
        matches!(
            self,
            ResourceKind::ManagedGenerated
                | ResourceKind::CargoTargetDir
                | ResourceKind::NodeModules
                | ResourceKind::SwiftPackageManagerBuildDir
                | ResourceKind::XcodeDerivedData
        )
    }

    /// Stable, snake_case tag for this kind — the single source of truth
    /// [`ResourceId::kind_tag`] delegates to, and that
    /// `actions list --json` (HORO-1047) also uses directly to project an
    /// [`crate::actions::Action::applies_to`] slice (which carries bare
    /// [`ResourceKind`] values, not a full [`ResourceId`]).
    pub fn tag(&self) -> &'static str {
        match self {
            ResourceKind::ManagedGenerated => "managed_generated",
            ResourceKind::ManagedCargoLibrary => "managed_cargo_library",
            ResourceKind::XcodeDerivedData => "xcode_derived_data",
            ResourceKind::HomebrewCache => "homebrew_cache",
            ResourceKind::CargoTargetDir => "cargo_target_dir",
            ResourceKind::CargoRegistryCache => "cargo_registry_cache",
            ResourceKind::NodeModules => "node_modules",
            ResourceKind::NodePackageManagerCache => "node_package_manager_cache",
            ResourceKind::DockerBuildCache => "docker_build_cache",
            ResourceKind::DockerImage => "docker_image",
            ResourceKind::DockerContainer => "docker_container",
            ResourceKind::DockerVolume => "docker_volume",
            ResourceKind::PipCache => "pip_cache",
            ResourceKind::UvCache => "uv_cache",
            ResourceKind::GoBuildCache => "go_build_cache",
            ResourceKind::GoModuleCache => "go_module_cache",
            ResourceKind::GradleCache => "gradle_cache",
            ResourceKind::MavenLocalRepository => "maven_local_repository",
            ResourceKind::SwiftPackageManagerCache => "swiftpm_cache",
            ResourceKind::SwiftPackageManagerBuildDir => "swiftpm_build_dir",
            ResourceKind::Unknown => "unknown",
        }
    }

    /// Every kind, in declaration order. Exhaustive by construction: the
    /// `every_variant_round_trips_through_its_tag` test below fails if a
    /// new variant is added to the enum without being added here, because
    /// [`from_tag`](Self::from_tag)'s own match arms and this list are
    /// checked against each other.
    pub const ALL: &'static [ResourceKind] = &[
        ResourceKind::ManagedGenerated,
        ResourceKind::XcodeDerivedData,
        ResourceKind::HomebrewCache,
        ResourceKind::CargoTargetDir,
        ResourceKind::CargoRegistryCache,
        ResourceKind::NodeModules,
        ResourceKind::NodePackageManagerCache,
        ResourceKind::DockerBuildCache,
        ResourceKind::DockerImage,
        ResourceKind::DockerContainer,
        ResourceKind::DockerVolume,
        ResourceKind::PipCache,
        ResourceKind::UvCache,
        ResourceKind::GoBuildCache,
        ResourceKind::GoModuleCache,
        ResourceKind::GradleCache,
        ResourceKind::MavenLocalRepository,
        ResourceKind::SwiftPackageManagerCache,
        ResourceKind::SwiftPackageManagerBuildDir,
        ResourceKind::ManagedCargoLibrary,
        ResourceKind::Unknown,
    ];

    /// Parses a [`tag`](Self::tag) back into its kind, or `None` for any
    /// string that is not exactly one of them (HORO-1310).
    ///
    /// Deliberately NOT lenient: no case folding, no trimming, no
    /// hyphen/underscore equivalence, no prefix matching. This is the
    /// parser an Autopilot resource-kind allowlist is built through — both
    /// from a CLI flag and from a persisted envelope file — so a typo must
    /// fail loudly rather than resolve to a neighbouring kind. An
    /// unrecognized tag naming a kind that does not exist is a smaller
    /// problem than `cargo_target` silently meaning
    /// [`ResourceKind::CargoTargetDir`].
    ///
    /// `"unknown"` does round-trip here — this function's job is parsing,
    /// not authorization. [`ResourceKind::Unknown`] is refused where it
    /// matters (it is unconditionally `PROTECTED` in
    /// [`crate::policy::classify`], and
    /// `crate::autopilot::AutopilotEnvelope` refuses to allowlist it at
    /// all), and a tag that parses to it is far better than one that
    /// silently parses to nothing.
    pub fn from_tag(tag: &str) -> Option<ResourceKind> {
        ResourceKind::ALL.iter().copied().find(|k| k.tag() == tag)
    }
}

/// Tool that owns/manages a resource.
///
/// One variant per *tool*, not per ecosystem (HORO-1543): `Pip` and `Uv`
/// are both Python and own separate caches in separate places, and a kind
/// reporting the wrong one of them would be a lie in the one field a user
/// reads to decide whether they recognise the thing being proposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OwningTool {
    Xcode,
    Homebrew,
    Cargo,
    Npm,
    Pnpm,
    Yarn,
    Docker,
    Pip,
    Uv,
    Go,
    Gradle,
    Maven,
    SwiftPm,
    None,
}

impl fmt::Display for OwningTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            OwningTool::Xcode => "xcode",
            OwningTool::Homebrew => "homebrew",
            OwningTool::Cargo => "cargo",
            OwningTool::Npm => "npm",
            OwningTool::Pnpm => "pnpm",
            OwningTool::Yarn => "yarn",
            OwningTool::Docker => "docker",
            OwningTool::Pip => "pip",
            OwningTool::Uv => "uv",
            OwningTool::Go => "go",
            OwningTool::Gradle => "gradle",
            OwningTool::Maven => "maven",
            OwningTool::SwiftPm => "swiftpm",
            OwningTool::None => "none",
        };
        f.write_str(s)
    }
}

/// How to locate a resource: a filesystem path, or a tool-native id (e.g.
/// a Docker build cache identifier) that has no single canonical path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceLocator {
    /// A filesystem path. MUST always be canonicalized before being stored
    /// here — never store a raw, un-canonicalized path.
    Path(PathBuf),
    /// A tool-native identifier with no single canonical filesystem path.
    Tool { tool: OwningTool, id: String },
}

impl fmt::Display for ResourceLocator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResourceLocator::Path(p) => write!(f, "{}", p.display()),
            ResourceLocator::Tool { tool, id } => write!(f, "{tool}:{id}"),
        }
    }
}

/// Stable identity of one resource. [`ResourceId`]'s [`Display`](std::fmt::Display) output is
/// the resource handle every CLI report, `--resource-id` selector and
/// hand-written `--plan-file` fixture uses — keep the format stable:
/// `"<resource_kind_snake_case>:<locator>"`, e.g.
/// `"cargo_target_dir:/Users/x/proj/target"`.
///
/// It is NOT what an LLM sees. As the example above shows, this string
/// embeds an absolute path for every path-backed resource kind, so
/// `crate::actions::llm` substitutes a positional wire alias before the
/// request leaves the machine (HORO-1298). Local use of this format is
/// unrestricted; adding an egress path for it is not.
#[derive(Debug, Clone)]
pub struct ResourceId {
    pub kind: ResourceKind,
    pub locator: ResourceLocator,
    /// The project root a detector actually discovered this resource
    /// under, BEFORE any symlink resolution — e.g. the entry from
    /// [`crate::detectors::DiscoveryContext::known_project_roots`] that
    /// [`crate::detectors::cargo::CargoDetector`] scanned to find this
    /// `target/` directory.
    ///
    /// This exists to fix HORO-1017: when a project's `target/` is a
    /// symlink to a physically different location, deriving the Cargo
    /// manifest path from `locator`'s canonicalized (symlink-resolved)
    /// path looks for `Cargo.toml` next to the *physical* target
    /// location, not next to the project root the detector actually
    /// discovered the resource under — and an unrelated project's
    /// `Cargo.toml` sitting next to that physical location would be
    /// picked up instead. `source_project_root` carries the real,
    /// pre-canonicalization root forward so actions can bind their
    /// manifest lookup to it instead of re-deriving identity from
    /// `locator`.
    ///
    /// `None` for every resource kind that has no such concept (Xcode,
    /// Homebrew, Node, Docker) — only the Cargo detector ever populates
    /// `Some(_)`.
    pub source_project_root: Option<PathBuf>,
    /// HORO-2358: set by the Cargo detector for a target it found without any
    /// owning workspace (a configured extra root, or `build.build-dir`).
    /// Unlike `source_project_root: None`, which older code reads as "derive
    /// the project from the target's parent", this is a positive statement
    /// that no owner was resolved. It lives on the resource so it survives
    /// revalidation, and `cargo.clean.target_dir` and the executor's scope
    /// re-resolution both refuse to guess an owner for it. Provenance, like
    /// `source_project_root`: not part of identity.
    pub ownership_unresolved: bool,
}

/// Identity is `kind` + `locator` only. `source_project_root` is
/// provenance metadata (see its own doc comment above), not part of
/// resource identity — two `ResourceId`s discovered via different raw
/// `--project-root` spellings of the same physical directory must still
/// be recognized as the same resource by any `HashSet<ResourceId>` /
/// `HashMap<ResourceId, _>` (HORO-1019).
impl PartialEq for ResourceId {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.locator == other.locator
    }
}

impl Eq for ResourceId {}

impl std::hash::Hash for ResourceId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
        self.locator.hash(state);
    }
}

impl ResourceId {
    pub fn new(kind: ResourceKind, locator: ResourceLocator) -> Self {
        Self {
            kind,
            locator,
            source_project_root: None,
            ownership_unresolved: false,
        }
    }

    /// Marks this resource as having no resolvable owning project. See
    /// [`ResourceId::ownership_unresolved`].
    pub fn with_unresolved_ownership(mut self) -> Self {
        self.ownership_unresolved = true;
        self
    }

    /// Attach the project root this resource was actually discovered
    /// under. See the field doc comment on [`ResourceId::source_project_root`]
    /// for why this exists.
    pub fn with_source_project_root(mut self, root: PathBuf) -> Self {
        self.source_project_root = Some(root);
        self
    }

    /// Stable, snake_case tag for `self.kind` — the same string
    /// [`ResourceId`]'s [`Display`](std::fmt::Display) impl uses before the locator. `pub`
    /// (HORO-954) so `actions::llm::LlmResourceView` can reuse this exact
    /// mapping instead of re-deriving its own copy of this match. Delegates
    /// to [`ResourceKind::tag`], the single source of truth.
    pub fn kind_tag(&self) -> &'static str {
        self.kind.tag()
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.kind_tag(), self.locator)
    }
}

/// Cheap identity fingerprint used to detect whether a resource observed
/// earlier is "the same" resource later (device+inode, mtime, and/or a
/// tool-reported revision string).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceFingerprint {
    pub dev_ino: Option<(u64, u64)>,
    pub mtime: Option<SystemTime>,
    pub tool_revision: Option<String>,
}

const FP_DEV_INO_BIT: u8 = 0b001;
const FP_MTIME_BIT: u8 = 0b010;
const FP_TOOL_REVISION_BIT: u8 = 0b100;

/// Error returned by [`decode_fingerprint_token`] when a token is
/// malformed — truncated, non-hex, an unsupported version prefix, or
/// otherwise not something [`encode_fingerprint_token`] could have
/// produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintTokenError(String);

impl fmt::Display for FingerprintTokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid fingerprint token: {}", self.0)
    }
}

impl std::error::Error for FingerprintTokenError {}

/// Encodes a [`ResourceFingerprint`] as an opaque, wire-safe string
/// (HORO-1051).
///
/// This exists so a future interactive `execute` subcommand (HORO-1055)
/// can carry the exact fingerprint the UI observed at `explain` time
/// across process boundaries to a later `execute` invocation, so
/// [`crate::policy::approval::authorize`] can compare it against the
/// freshly-observed fingerprint at execution time — reusing the existing
/// fingerprint-pinning invariant `authorize` already enforces via
/// `PartialEq`, not inventing a new consent mechanism. The only contract
/// callers may rely on is: `decode_fingerprint_token(&encode_fingerprint_token(fp))
/// == Ok(fp)` for every `fp`. The string layout is deliberately
/// undocumented outside this pair of functions and must be treated as
/// opaque.
///
/// Internally: `"v1:"` followed by a hex-encoded, hand-rolled binary
/// layout — a 1-byte presence bitmask, then each present field in
/// `dev_ino`, `mtime`, `tool_revision` order. `mtime` is stored as a sign
/// byte plus 8-byte seconds and 4-byte nanoseconds (big-endian) relative
/// to `UNIX_EPOCH`, which preserves full `SystemTime` precision — no
/// rounding to whole seconds.
pub fn encode_fingerprint_token(fingerprint: &ResourceFingerprint) -> String {
    let mut flags = 0u8;
    if fingerprint.dev_ino.is_some() {
        flags |= FP_DEV_INO_BIT;
    }
    if fingerprint.mtime.is_some() {
        flags |= FP_MTIME_BIT;
    }
    if fingerprint.tool_revision.is_some() {
        flags |= FP_TOOL_REVISION_BIT;
    }

    let mut bytes = vec![flags];

    if let Some((dev, ino)) = fingerprint.dev_ino {
        bytes.extend_from_slice(&dev.to_be_bytes());
        bytes.extend_from_slice(&ino.to_be_bytes());
    }

    if let Some(mtime) = fingerprint.mtime {
        let (sign, duration) = match mtime.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => (1u8, d),
            Err(e) => (0u8, e.duration()),
        };
        bytes.push(sign);
        bytes.extend_from_slice(&duration.as_secs().to_be_bytes());
        bytes.extend_from_slice(&duration.subsec_nanos().to_be_bytes());
    }

    if let Some(revision) = &fingerprint.tool_revision {
        let raw = revision.as_bytes();
        bytes.extend_from_slice(&(raw.len() as u32).to_be_bytes());
        bytes.extend_from_slice(raw);
    }

    let mut token = String::with_capacity(bytes.len() * 2 + 3);
    token.push_str("v1:");
    for byte in bytes {
        token.push_str(&format!("{byte:02x}"));
    }
    token
}

/// Reads exactly `n` bytes starting at `*cursor`, advancing `*cursor` past
/// them. Shared truncation/overflow check for every field
/// [`decode_fingerprint_token`] pulls off the wire.
fn take_bytes<'a>(
    bytes: &'a [u8],
    cursor: &mut usize,
    n: usize,
) -> Result<&'a [u8], FingerprintTokenError> {
    let end = cursor
        .checked_add(n)
        .ok_or_else(|| FingerprintTokenError("length overflow".to_string()))?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or_else(|| FingerprintTokenError("truncated payload".to_string()))?;
    *cursor = end;
    Ok(slice)
}

/// Decodes a token produced by [`encode_fingerprint_token`] back into a
/// [`ResourceFingerprint`]. See that function's doc comment for the
/// round-trip contract this must uphold.
pub fn decode_fingerprint_token(token: &str) -> Result<ResourceFingerprint, FingerprintTokenError> {
    let hex = token.strip_prefix("v1:").ok_or_else(|| {
        FingerprintTokenError("unsupported or missing version prefix".to_string())
    })?;

    if hex.len() % 2 != 0 {
        return Err(FingerprintTokenError("odd-length hex payload".to_string()));
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let s = std::str::from_utf8(chunk)
            .map_err(|_| FingerprintTokenError("non-UTF8 hex payload".to_string()))?;
        let byte = u8::from_str_radix(s, 16)
            .map_err(|_| FingerprintTokenError("invalid hex byte".to_string()))?;
        bytes.push(byte);
    }

    let mut cursor = 0usize;
    let flags = *take_bytes(&bytes, &mut cursor, 1)?.first().unwrap();

    let dev_ino = if flags & FP_DEV_INO_BIT != 0 {
        let dev = u64::from_be_bytes(take_bytes(&bytes, &mut cursor, 8)?.try_into().unwrap());
        let ino = u64::from_be_bytes(take_bytes(&bytes, &mut cursor, 8)?.try_into().unwrap());
        Some((dev, ino))
    } else {
        None
    };

    let mtime = if flags & FP_MTIME_BIT != 0 {
        let sign = *take_bytes(&bytes, &mut cursor, 1)?.first().unwrap();
        let secs = u64::from_be_bytes(take_bytes(&bytes, &mut cursor, 8)?.try_into().unwrap());
        let nanos = u32::from_be_bytes(take_bytes(&bytes, &mut cursor, 4)?.try_into().unwrap());
        let duration = std::time::Duration::new(secs, nanos);
        let t = if sign == 1 {
            SystemTime::UNIX_EPOCH.checked_add(duration)
        } else {
            SystemTime::UNIX_EPOCH.checked_sub(duration)
        };
        Some(t.ok_or_else(|| FingerprintTokenError("mtime out of range".to_string()))?)
    } else {
        None
    };

    let tool_revision = if flags & FP_TOOL_REVISION_BIT != 0 {
        let len =
            u32::from_be_bytes(take_bytes(&bytes, &mut cursor, 4)?.try_into().unwrap()) as usize;
        let raw = take_bytes(&bytes, &mut cursor, len)?;
        Some(
            String::from_utf8(raw.to_vec())
                .map_err(|_| FingerprintTokenError("invalid utf8 tool_revision".to_string()))?,
        )
    } else {
        None
    };

    if cursor != bytes.len() {
        return Err(FingerprintTokenError(
            "trailing bytes after payload".to_string(),
        ));
    }

    Ok(ResourceFingerprint {
        dev_ino,
        mtime,
        tool_revision,
    })
}

/// Static, per-kind property: can this resource be regenerated, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Regenerability {
    RegenerableByTool,
    RegenerableByRebuild,
    NotRegenerable,
    Unknown,
}

/// Per-instance judgment of what happens if this specific resource is
/// removed. Distinct from [`Regenerability`] (a static per-kind property):
/// `Recoverability` is the detector's judgment about *this* observed
/// instance.
///
/// Load-bearing, not reporting-only (HORO-1553): until that ticket the
/// field on [`Evidence`] was read by no decision anywhere, so a detector
/// setting `Irreversible` on a resource achieved nothing beyond a line in a
/// report. [`crate::policy::classify`] now diverts `Irreversible` to
/// `ASK`/[`crate::policy::ReasonCode::RecoverabilityIrreversible`], and
/// `crate::autopilot::is_preauthorizable` refuses to let that reason be
/// consented to in advance. There is deliberately no `Unknown` variant
/// here: a detector that does not know says so through
/// [`Regenerability::Unknown`], which is the axis `classify` reads for
/// absence of knowledge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recoverability {
    RegenerableByTool,
    RegenerableByRebuild,
    Irreversible,
}

/// A stable identifier for a pre-registered, typed cleanup action. Defined
/// here (not in an `actions` module, which doesn't exist yet) because
/// [`NativeCleanup`] needs it now; the future `actions` module will reuse
/// this same type rather than defining its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActionId(pub &'static str);

/// Whether a detector knows of a safe, native cleanup command for this
/// resource kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeCleanup {
    Available(ActionId),
    Unsupported,
}

/// One discrete field of evidence that [`ResourceKind::required_evidence`]
/// can require and [`Evidence::completeness`] checks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvidenceField {
    LogicalBytes,
    ReclaimableBytes,
    LastModified,
    OpenByProcess,
    ProcessCwdMatch,
    GitState,
    ToolLiveness,
    /// HORO-1825: whether a recognized hook/daemon/LaunchAgent config or a
    /// running process references a file inside this resource.
    ExecutableDependency,
    /// HORO-1824 §5: whether Cargo's own config-resolved target-dir
    /// identity/scope was established. Required for
    /// [`ResourceKind::CargoTargetDir`] only.
    TargetOwnership,
}

/// What each field *is*, in the words a user would use for it.
///
/// Needed because `ActionError::MissingRequiredEvidence` is a user-facing
/// refusal — it reaches a terminal via `clean --dry-run` and a row in the
/// menu-bar app's AI Plan card — and "OpenByProcess" describes the variant
/// rather than the missing measurement.
impl fmt::Display for EvidenceField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let described = match self {
            Self::LogicalBytes => "how big it is",
            Self::ReclaimableBytes => "how much space removing it would free",
            Self::LastModified => "when it was last changed",
            Self::OpenByProcess => "whether a running process has it open",
            Self::ProcessCwdMatch => "whether a running process is working inside it",
            Self::GitState => "the state of its git repository",
            Self::ToolLiveness => "whether the tool that owns it is running",
            Self::ExecutableDependency => {
                "whether a configured hook or daemon depends on a file inside it"
            }
            Self::TargetOwnership => {
                "whether Cargo's own config resolves this target directory locally or shares it"
            }
        };
        write!(f, "{described}")
    }
}

/// A single process discovered (via [`crate::evidence::correlate`]) to
/// have a resource open, or to have it as its current working directory.
///
/// `identity` (HORO-1823 §4.1) is populated best-effort, after the holder
/// itself has already been recorded: a failed or partial identity probe
/// NEVER removes this `ProcessRef` from whatever list it lives in, and
/// never downgrades `Unavailable` into an empty/default
/// [`ProcessIdentity`] — the holder's mere presence is what `classify`'s
/// `process_active` check (`src/policy/engine.rs`) keys on, and that check
/// never reads `identity` at all. Identity only adds an EXPLANATION for
/// reporting (see [`ProcessClaim`] / `derive_claim`); it can never remove a
/// veto (ADR-0001 §4.1 "C1").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRef {
    pub pid: u32,
    pub command: String,
    pub identity: ProbeOutcome<ProcessIdentity>,
}

impl ProcessRef {
    /// Convenience constructor for the common case (no identity probe run
    /// yet) — used by every pre-HORO-1823 call site so adding this field
    /// did not require threading a new argument through probes whose job
    /// is "who holds this resource", not "who are they" (identity is
    /// filled in by a later, separate enrichment pass; see
    /// `crate::evidence::correlate::process_identity`).
    pub fn new(pid: u32, command: String) -> Self {
        Self {
            pid,
            command,
            identity: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
        }
    }

    pub fn with_identity(mut self, identity: ProbeOutcome<ProcessIdentity>) -> Self {
        self.identity = identity;
        self
    }
}

/// How a process relates to `launchd` (HORO-1823 §4.1). `PPID == 1` alone
/// is NEVER read as "orphan" — on macOS every reparented process's parent
/// becomes `launchd` (pid 1), so that alone proves nothing about
/// supervision. Only a positive `launchctl list` match proves
/// `LaunchdJob`; a clean negative (not in the list, but able to run the
/// query) proves `None`; any probe failure, or `PPID == 1` with no
/// positive match, is `Unknown` — never upgraded to either definite value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supervisor {
    LaunchdJob,
    None,
    Unknown,
}

/// Bounded, read-only process identity (HORO-1823 §4.1). Every field is
/// OBSERVED (direct read), never inferred from naming or content.
///
/// The identity key for any cross-sample comparison is the full tuple
/// `(pid, start_time, uid, exe.dev, exe.ino)` — see
/// `crate::evidence::correlate::process_identity::identity_tuple_matches`.
/// A tuple mismatch resets any derived claim to [`ProcessClaim::Unknown`];
/// it is never read as "the process exited" (PID reuse is real and is
/// explicitly in scope, ADR-0001 §4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    /// `ps -o lstart=` under `LC_ALL=C`, 1s resolution.
    pub start_time: SystemTime,
    /// `ps -o uid=`.
    pub uid: u32,
    /// `ps -o ppid=`.
    pub ppid: u32,
    /// `ps -o pgid=`.
    pub pgid: u32,
    /// `ps -o stat=` contains `Z`.
    pub state_zombie: bool,
    /// `lsof -a -d txt -F n` for this pid, resolved to canonical
    /// path/dev/ino. `Unavailable` on probe failure — never silently
    /// treated as "no executable mapping" (that would hide a real
    /// dependency).
    pub exe: ProbeOutcome<ExeIdentity>,
    pub supervisor: Supervisor,
}

/// Evidence-only explanation of why a process holder looks the way it
/// does (HORO-1823 §4.1 / §5). **Never consumed by `classify` or
/// `is_preauthorizable`** — attaching a claim can only add words to a
/// report, never remove or add a policy veto. See
/// `crate::evidence::correlate::process_identity::derive_claim`, whose
/// signature deliberately accepts no external/remote state (Jira, branch
/// merge status, etc. — ADR-0001 §4.1 "C6").
///
/// A single evidence-collection pass has no progress dimension (no two
/// samples to compare CPU time across), so `derive_claim` only ever
/// produces [`Self::IdleButValid`] or [`Self::Unknown`] today.
/// [`Self::Active`], [`Self::Stalled`] and [`Self::AbandonedCandidate`]
/// are defined now so a future multi-sample pass (HORO-1827's observation
/// history) can populate them without another breaking change to this
/// enum, but nothing in this ticket emits them — see the PR body for why
/// that is a deliberate, flagged scope decision, not an oversight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessClaim {
    /// Holds the build lock, or CPU time advanced between two same-tuple
    /// samples. Not emitted by a single-pass probe (see above).
    Active,
    /// Alive, supervised by `launchd`, no CPU progress observed (or none
    /// observable yet).
    IdleButValid,
    /// Same identity tuple across a sampling window, no CPU progress,
    /// still holds the resource. Requires multi-sample history; not
    /// emitted by a single-pass probe.
    Stalled,
    /// Same identity tuple, no progress, supervisor `None`/`Unknown`, no
    /// build lock. Requires multi-sample history; not emitted by a
    /// single-pass probe. Never removes a veto on its own (C1) — see
    /// `ProcessRef` doc comment.
    AbandonedCandidate,
    /// Any probe failed, the identity tuple mismatched across samples,
    /// the process is a zombie, or the identity could not be established
    /// at all. The conservative default for a single-pass probe when
    /// supervision is not positively confirmed.
    Unknown,
}

/// Canonical filesystem identity of a resolved executable (HORO-1825
/// §4.3). Path + device + inode only — never a name, version or content
/// digest, which policy must not match on (§6 "naming spoofing" threat).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeIdentity {
    /// Canonical path of the final, non-symlink target.
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
}

/// A closed, stable vocabulary naming which recognized config this
/// reference came from (HORO-1825 §4.3). Never carries raw file content —
/// only a structural pointer (see [`DependencyRef::pointer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceTag {
    ClaudeUserSettings,
    ClaudeUserLocal,
    ClaudeManaged,
    /// `alias` is a display-safe label for the configured root this came
    /// from (e.g. an index like `"root-0"`), never the real path.
    ClaudeProject(String),
    CodexHooks,
    CodexNotify,
    /// `alias` is the LaunchAgent's label, which is itself just a
    /// reverse-DNS-shaped string already safe to show.
    LaunchAgent(String),
    PathEntry,
    /// Not a config file — the `lsof`-backed running-process check itself
    /// (`running_inside`). Carried as a `SourceTag` so its own failure can
    /// be recorded as an ordinary `UnresolvedRef`, the same vocabulary
    /// every other sub-probe's failure uses, rather than a special case.
    RunningProcesses,
}

impl SourceTag {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceTag::ClaudeUserSettings => "claude_user_settings",
            SourceTag::ClaudeUserLocal => "claude_user_local",
            SourceTag::ClaudeManaged => "claude_managed",
            SourceTag::ClaudeProject(_) => "claude_project",
            SourceTag::CodexHooks => "codex_hooks",
            SourceTag::CodexNotify => "codex_notify",
            SourceTag::LaunchAgent(_) => "launch_agent",
            SourceTag::PathEntry => "path_entry",
            SourceTag::RunningProcesses => "running_processes",
        }
    }
}

/// Whether a [`DependencyRef`]'s resolution came from reading an absolute
/// (or `~/`-prefixed) path directly out of a recognized config
/// (`Observed`), or from resolving a bare command name against Glomeris's
/// own `PATH` (`Inferred`) — which §4.3's independent-review amendment
/// says is NEVER sufficient on its own to conclude a clean negative,
/// because the hook runtime's actual PATH may diverge from Glomeris's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    Observed,
    Inferred,
}

/// One confirmed reference from a recognized source into a resource
/// (HORO-1825 §4.3). A non-empty `Vec<DependencyRef>` on
/// [`ExecutableDependencyReport::references_inside`] makes a resource
/// unconditionally `PROTECTED` — see `classify` step 2b.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyRef {
    pub source: SourceTag,
    /// Structural location only, e.g. `"hooks.PostToolUse[0].hooks[1]"` —
    /// never the raw command string (§4.3 "never captured").
    pub pointer: String,
    /// Canonical path of the final resolved target.
    pub resolved: PathBuf,
    pub exe: ExeIdentity,
    pub provenance: Provenance,
    /// `true` for a reference read from a config file (will run on the
    /// *next* invocation of that hook/daemon); `false` for a reference
    /// that only came from an already-running process.
    pub next_invocation: bool,
}

/// A reference Glomeris could not resolve to a confirmed in/out verdict —
/// the catch-all fail-closed bucket. A non-empty `Vec<UnresolvedRef>` on
/// an executable-bearing kind's [`ExecutableDependencyReport::unresolved`]
/// is never a clean negative (§4.3, §8) — HORO-1868: it is NOT uniformly
/// `ASK ExecutableDependencyUnknown` any more. Each entry whose
/// [`UnresolvedRef::is_examined_reference`] is true is `Protected
/// ProtectedUnresolvedExecutableDependency`; only
/// [`UnresolvedRef::SourceUnreadable`] (a whole source failed to read,
/// never examined at the reference level) stays `Ask
/// ExecutableDependencyUnknown`. See `classify` step 2c.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnresolvedRef {
    /// The command contained a shell metacharacter, an unbalanced quote,
    /// or a relative (non-`~/`, non-absolute) path argument with no
    /// defined resolution cwd.
    NonInspectable { source: SourceTag, pointer: String },
    /// A bare-name head did not resolve against Glomeris's own `PATH`.
    NotOnPath { source: SourceTag, pointer: String },
    /// A bare-name head DID resolve against Glomeris's own `PATH`, but
    /// that is not sufficient to conclude a clean negative (PATH-shadowing
    /// amendment, §4.3): the hook runtime's actual PATH may differ.
    PathResolutionDivergent { source: SourceTag, pointer: String },
    /// A recognized source file exists but could not be read, parsed, or
    /// matched a known schema.
    SourceUnreadable { source: SourceTag },
    /// The symlink chain looped or exceeded the 40-hop bound.
    SymlinkLoopOrTooDeep { source: SourceTag, pointer: String },
    /// A resolved (or dangling) path's relationship to the resource could
    /// not be determined — an intermediate directory in its chain does not
    /// exist, so it cannot be canonicalized to check whether it lands
    /// inside the resource. Never read as "not inside" — that would be a
    /// clean negative built on a gap, not an observation.
    PathResolutionIndeterminate { source: SourceTag, pointer: String },
    /// A recognized source's file was read successfully, but one entry
    /// inside it doesn't match the expected schema at this structural
    /// pointer (e.g. a hook entry with no string `command`, or a
    /// LaunchAgent's `ProgramArguments` present but not an array) — a
    /// malformed-but-present entry, never silently skipped as if it
    /// simply didn't exist.
    MalformedSchema { source: SourceTag, pointer: String },
    /// HORO-1826 §4.4: a post-action re-stat of ONE already-known
    /// dependency's own resolved path failed for a reason that is not a
    /// confirmed absence (permission denied, I/O error, or an injected
    /// failure standing in for "the health probe did not complete").
    ///
    /// Deliberately its own variant rather than reusing
    /// [`UnresolvedRef::SourceUnreadable`] (independent-review finding on
    /// PR #163): `SourceUnreadable` carries no `pointer` BY DESIGN,
    /// because it means "the whole config file failed to read, which
    /// blocks every pointer from that source" — a strictly wider claim.
    /// Reusing it here to mean the narrower "this one dependency's own
    /// re-stat failed" would make [`UnresolvedRef::pointer`] return
    /// `None` for a failure that is actually scoped to one pointer,
    /// which [`crate::evidence::correlate::host_integrity::compare_host_integrity`]
    /// reads as "matches any pointer from this source" — silently
    /// masking a genuinely missing SIBLING dependency (same `SourceTag`,
    /// different pointer, same config file) into `Unverified` instead of
    /// the correct `Degraded`. This variant keeps the pointer, so that
    /// masking cannot happen.
    ///
    /// Also carries `resolved` (round-3 independent review of PR #163):
    /// `(source, pointer)` is STILL not a unique key for one dependency —
    /// `resolve_command` can legitimately push multiple [`DependencyRef`]s
    /// that share one exact `(source, pointer)` (e.g. a command whose head
    /// AND an absolute-path argument both resolve inside the same
    /// resource), each with its own `resolved` path. Without `resolved`
    /// here, this one dependency's own restat failure would match EVERY
    /// sibling sharing its `(source, pointer)` in
    /// [`crate::evidence::correlate::host_integrity::compare_host_integrity`],
    /// masking a genuinely missing sibling (same source, same pointer,
    /// different `resolved`) into `Unverified` instead of `Degraded` — the
    /// exact masking bug this variant was introduced to close, recurring
    /// one level deeper. `resolved` narrows the match back down to this
    /// one dependency.
    RestatFailed {
        source: SourceTag,
        pointer: String,
        resolved: PathBuf,
    },
    /// HORO-1868 (commit 2, a real gap found during this ticket's design
    /// pass): a candidate's symlink chain resolved successfully AND
    /// matched inside the resource (`ChainMatch::Yes` in
    /// `resolve_command`/the PATH-entry equivalent), but the follow-up
    /// `exe_identity_of` stat call on the final resolved path then
    /// failed. Previously this collapsed into the pointer-less
    /// [`UnresolvedRef::SourceUnreadable`], which is wrong: a reference
    /// CONFIRMED inside the resource whose identity merely couldn't be
    /// stat'd is a stronger finding than "the whole source failed to
    /// read" — lumping it with genuine source-read failures let a bare
    /// unresolvable name (`NotOnPath`, now `Protected` via
    /// `is_examined_reference`) become MORE protected than a reference
    /// already confirmed to resolve inside the resource, which is
    /// backwards. This variant follows the [`Self::RestatFailed`]
    /// precedent exactly (same three fields, same reasoning for why
    /// `resolved` is needed to avoid masking a sibling dependency sharing
    /// one `(source, pointer)` — see that variant's doc comment).
    /// `is_examined_reference` is `true` for this variant, so it
    /// classifies `Protected ProtectedUnresolvedExecutableDependency`,
    /// consistent with a confirmed-inside-resource reference's risk.
    ReferenceIdentityUnconfirmed {
        source: SourceTag,
        pointer: String,
        resolved: PathBuf,
    },
}

impl UnresolvedRef {
    pub fn source(&self) -> &SourceTag {
        match self {
            UnresolvedRef::NonInspectable { source, .. }
            | UnresolvedRef::NotOnPath { source, .. }
            | UnresolvedRef::PathResolutionDivergent { source, .. }
            | UnresolvedRef::SourceUnreadable { source }
            | UnresolvedRef::SymlinkLoopOrTooDeep { source, .. }
            | UnresolvedRef::PathResolutionIndeterminate { source, .. }
            | UnresolvedRef::MalformedSchema { source, .. }
            | UnresolvedRef::RestatFailed { source, .. }
            | UnresolvedRef::ReferenceIdentityUnconfirmed { source, .. } => source,
        }
    }

    /// The structural pointer this unresolved entry is about, when it has
    /// one. Only [`UnresolvedRef::SourceUnreadable`] carries none — a
    /// whole config file failed to read, which blocks every entry from
    /// that source, not just one pointer.
    ///
    /// HORO-1826: used to disambiguate two dependencies that share one
    /// `SourceTag` (e.g. two hooks in the same `ClaudeUserSettings`
    /// file) — matching on `source()` alone would let one dependency's
    /// genuinely confirmed `Missing` get masked into `Unverified` by an
    /// unrelated entry's `unresolved` record for the same source.
    pub fn pointer(&self) -> Option<&str> {
        match self {
            UnresolvedRef::NonInspectable { pointer, .. }
            | UnresolvedRef::NotOnPath { pointer, .. }
            | UnresolvedRef::PathResolutionDivergent { pointer, .. }
            | UnresolvedRef::SymlinkLoopOrTooDeep { pointer, .. }
            | UnresolvedRef::PathResolutionIndeterminate { pointer, .. }
            | UnresolvedRef::MalformedSchema { pointer, .. }
            | UnresolvedRef::RestatFailed { pointer, .. }
            | UnresolvedRef::ReferenceIdentityUnconfirmed { pointer, .. } => Some(pointer),
            UnresolvedRef::SourceUnreadable { .. } => None,
        }
    }

    /// The specific dependency path this unresolved entry is scoped to,
    /// when it has one. Only [`UnresolvedRef::RestatFailed`] carries a
    /// `resolved` path — every other variant arises before any candidate
    /// is resolved to a concrete path at all, so `None` here means the
    /// wider claim "matches any `resolved` path at this `(source,
    /// pointer)`", exactly as `pointer()` returning `None` for
    /// [`UnresolvedRef::SourceUnreadable`] means "matches any pointer at
    /// this source".
    ///
    /// HORO-1826 (round-3 independent review of PR #163): `resolve_command`
    /// can legitimately push multiple [`DependencyRef`]s sharing one exact
    /// `(source, pointer)` with different `resolved` paths. Matching a
    /// [`UnresolvedRef::RestatFailed`] on `(source, pointer)` alone would
    /// mask a genuinely missing SIBLING dependency (same source, same
    /// pointer, different `resolved`) into `Unverified` — this accessor
    /// lets [`crate::evidence::correlate::host_integrity::compare_host_integrity`]
    /// narrow the match back down to the one dependency this restat
    /// failure actually concerns.
    pub fn resolved(&self) -> Option<&std::path::Path> {
        match self {
            UnresolvedRef::RestatFailed { resolved, .. }
            | UnresolvedRef::ReferenceIdentityUnconfirmed { resolved, .. } => Some(resolved),
            _ => None,
        }
    }

    /// HORO-1868: true when an entry from a recognized source was
    /// EXAMINED, but its target couldn't be confirmed — a neutral
    /// evidence fact, not a policy judgment. `classify` step 2c sends
    /// every such entry to `Protected
    /// ProtectedUnresolvedExecutableDependency`, unconditionally.
    ///
    /// Deliberately exhaustive with no `_ =>` arm: a new `UnresolvedRef`
    /// variant must make an explicit policy choice here before it
    /// compiles, rather than silently inheriting whichever arm happens to
    /// sit above a wildcard.
    ///
    /// Only [`UnresolvedRef::SourceUnreadable`] is `false` — the whole
    /// source (a config file, or the running-process probe) failed to
    /// read or parse, so no individual reference was ever examined at
    /// all; that stays `Ask ExecutableDependencyUnknown` (`classify` step
    /// 6). This is the only behavioral narrowing of
    /// `ExecutableDependencyUnknown`'s previous meaning (HORO-1825): it
    /// now covers only source-read failures, never an examined-but-
    /// unresolved reference.
    ///
    /// [`UnresolvedRef::RestatFailed`] is `true` as a fail-safe: today it
    /// is produced only by HORO-1826's post-action `host_integrity`
    /// re-stat, which never flows back into `classify` (that compares
    /// `HostIntegrityStatus`, not policy class) — so this arm is
    /// currently unreachable from `classify`'s step 2c in practice. It is
    /// included anyway so that if a future caller ever threads a
    /// `RestatFailed` entry into a fresh `ExecutableDependencyReport`
    /// ahead of classification, it fails closed to `Protected` rather
    /// than silently falling through to whatever the next revision of
    /// this match happens to default to.
    pub fn is_examined_reference(&self) -> bool {
        match self {
            UnresolvedRef::NotOnPath { .. }
            | UnresolvedRef::PathResolutionDivergent { .. }
            | UnresolvedRef::NonInspectable { .. }
            | UnresolvedRef::SymlinkLoopOrTooDeep { .. }
            | UnresolvedRef::PathResolutionIndeterminate { .. }
            | UnresolvedRef::MalformedSchema { .. }
            | UnresolvedRef::RestatFailed { .. }
            | UnresolvedRef::ReferenceIdentityUnconfirmed { .. } => true,
            UnresolvedRef::SourceUnreadable { .. } => false,
        }
    }
}

/// Cargo's ownership relationship to its own config-resolved target
/// directory, relative to the workspace root a detector discovered it
/// under (HORO-1824 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetScope {
    /// `canonical(resolved_target)` is under `canonical(workspace_root)`,
    /// and the discovered locator equals it — the ordinary, single-owner
    /// case.
    Local,
    /// The locator is `<root>/target`, but the root's own `cargo
    /// metadata` resolution lands elsewhere (pre-shared-config
    /// leftovers: a directory nothing points at any more).
    Orphan,
    /// `canonical(resolved_target)` is outside `workspace_root` — a
    /// global config, a nested config, or a symlinked-out `target/`.
    /// Fan-out is unbounded: any workspace on the machine may share it.
    /// **Permanently non-preauthorizable** (ADR-0001 §16.2, founder-
    /// settled) — see `crate::policy::ReasonCode::SharedBuildCacheBlastRadius`.
    Redirected,
}

/// Cargo target ownership, as resolved by `cargo metadata
/// --format-version 1 --no-deps --offline` (HORO-1824 §4.2). Every path
/// here is canonicalized before comparison; never derived by raw string
/// equality (macOS `/var` vs `/private/var` makes that method lie).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoTargetScope {
    /// Canonical `target_directory` cargo itself reports.
    pub resolved_target: PathBuf,
    /// Canonical `build_directory`, when cargo reports one distinct from
    /// `resolved_target` — report-only, never a policy input.
    pub resolved_build_dir: Option<PathBuf>,
    /// Canonical `workspace_root` cargo itself reports.
    pub workspace_root: PathBuf,
    pub scope: TargetScope,
    /// Whether the resource THIS evidence is about is literally
    /// `<project_root>/target` for the SAME project root cargo metadata
    /// was just run against — `false` for a resource surfaced via
    /// discovery widening (HORO-1824 §4.2), or for any resource whose
    /// locator does not match its own project root's plain target dir.
    ///
    /// Security-critical (flagged by independent review): this field,
    /// NOT `scope` alone, is what `classify()` uses to decide whether
    /// `Orphan`/`Local` may pass without a veto. The naive "compare
    /// `scope` alone" design has a real gap — a widened resource's own
    /// `locator` always trivially equals the `resolved_target` it was
    /// discovered at, so re-resolving scope against it at REVALIDATION
    /// time (a different call than discovery, with no memory of why this
    /// resource was ever surfaced) can recompute `Local` even though
    /// discovery-time correctly saw `Orphan`/`Redirected` from a
    /// contributing root's perspective. Keying the veto on
    /// `is_direct_locator` instead closes that gap: it is recomputed the
    /// same way at every call (`canonical(locator) ==
    /// canonical(project_root.join("target"))`), so it cannot silently
    /// flip permissive between discovery and execution.
    pub is_direct_locator: bool,
}

/// Result of the HORO-1825 §4.3 executable-dependency correlation probe,
/// run for every [`ResourceLocator::Path`] resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableDependencyReport {
    /// Non-empty => the resource is an installed executable dependency =>
    /// `classify` step 2b sends it unconditionally to `PROTECTED`.
    pub references_inside: Vec<DependencyRef>,
    /// A currently-running process whose executable mapping (lsof `txt`)
    /// resolves inside the resource. Non-empty => `ASK
    /// ExecutableRunningFromResource` (`classify` step 6).
    pub running_inside: Vec<ProcessRef>,
    /// Non-empty => a fail-closed catch for every reference Glomeris
    /// could not clear, for an executable-bearing kind. HORO-1868: an
    /// entry that was an EXAMINED reference
    /// ([`UnresolvedRef::is_examined_reference`]) sends it to `Protected
    /// ProtectedUnresolvedExecutableDependency` (`classify` step 2c);
    /// otherwise (source-read failure only) it is `Ask
    /// ExecutableDependencyUnknown` (`classify` step 6).
    pub unresolved: Vec<UnresolvedRef>,
    /// Which recognized sources were actually examined, for display only
    /// — never policy input.
    pub sources_examined: Vec<SourceTag>,
}

impl ExecutableDependencyReport {
    /// The clean-negative report: every recognized source was examined,
    /// absent (ENOENT), and nothing in it or any running process pointed
    /// inside the resource.
    pub fn empty() -> Self {
        Self {
            references_inside: Vec::new(),
            running_inside: Vec::new(),
            unresolved: Vec::new(),
            sources_examined: Vec::new(),
        }
    }

    pub fn is_clean(&self) -> bool {
        self.references_inside.is_empty()
            && self.running_inside.is_empty()
            && self.unresolved.is_empty()
    }
}

/// Tri-state verdict for one dependency's pre/post comparison, or for a
/// whole run (ADR-0001 §4.4, HORO-1826). `Degraded` and `Unverified` both
/// withhold confidence; only `Ok` is a positive claim. There is
/// deliberately no `Default` and no ordering that would let a fold over
/// several statuses silently settle on `Ok` by omission — callers combine
/// them explicitly (see
/// [`crate::evidence::correlate::host_integrity::compare_host_integrity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrityStatus {
    /// Same resolved path and same (dev, ino) as the pre-action snapshot.
    Ok,
    /// Was present pre-action; now missing or changed post-action.
    Degraded,
    /// Either probe failed (pre or post), the run crashed/aborted before
    /// the post-probe could run, or sources_examined was incomplete on
    /// either side. Never collapsed into `Ok` — a failed observation is
    /// not a clean one.
    Unverified,
}

impl IntegrityStatus {
    /// Stable snake_case tag — the single producer for every surface that
    /// needs to render this as a string (CLI `--json`, the audit log),
    /// following the same convention as [`SourceTag::as_str`].
    pub fn as_str(&self) -> &'static str {
        match self {
            IntegrityStatus::Ok => "ok",
            IntegrityStatus::Degraded => "degraded",
            IntegrityStatus::Unverified => "unverified",
        }
    }
}

/// One pre-action [`DependencyRef`] compared against its post-action
/// counterpart (HORO-1826). Only file identity (`resolved`/`exe`) drives
/// `status` — a process that was running pre-action and has since exited
/// is NOT itself a degradation; see
/// [`ExecutableDependencyReport::running_inside`], which this comparison
/// never reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyIntegrityEntry {
    pub source: SourceTag,
    pub pointer: String,
    pub pre_resolved: PathBuf,
    pub pre_exe: ExeIdentity,
    pub status: IntegrityStatus,
}

/// Whole-run host-integrity report (HORO-1826 §4.4): the HORO-1825 §4.3
/// dependency report taken immediately before and after an action,
/// compared per dependency. Produced only when there was something to
/// verify — see [`crate::executor::execute`]'s gating — never a
/// placeholder "all OK" for a run nothing was checked on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIntegrityReport {
    /// `Ok` only if every entry is `Ok` and both the pre- and post-action
    /// probes were fully observed with nothing left unresolved. Any
    /// `Degraded` entry makes this `Degraded`; otherwise any failed/
    /// incomplete probe makes this `Unverified`. Never `Ok` by default or
    /// omission (ADR-0001 §4.4).
    pub status: IntegrityStatus,
    pub entries: Vec<DependencyIntegrityEntry>,
}

impl HostIntegrityReport {
    /// A short, path-free human sentence describing a non-`Ok` verdict,
    /// or `None` for `Ok` — the single producer for every surface that
    /// needs to say *why* a run is not all-clear without repeating a raw
    /// dependency path into a report (ADR-0001 §6 privacy row: host
    /// config/hook-binary paths are more sensitive than the resource's
    /// own path and never belong in a reporting surface). Used by both
    /// the recovery-loop's per-action caveat note
    /// (`crate::executor::recovery_loop`) and the single-action
    /// `glomeris execute` report (`crate::reporting::dto::ExecuteReport`),
    /// so the two surfaces cannot drift into different wording for the
    /// same fact.
    pub fn summary_note(&self) -> Option<String> {
        match self.status {
            IntegrityStatus::Ok => None,
            IntegrityStatus::Degraded => Some(format!(
                "host-dependency integrity DEGRADED ({} dependency record(s))",
                self.entries.len()
            )),
            IntegrityStatus::Unverified => {
                Some("host-dependency integrity could not be verified".to_string())
            }
        }
    }
}

/// Git repository state for a resource's containing directory, as
/// determined by [`crate::evidence::correlate::GitProbe`].
///
/// This type only exists when `path` is genuinely inside a git working
/// tree — see the doc comment on [`Evidence::git_state`] for why the
/// field wraps this in `Option`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitState {
    /// The working tree this resource sits in. For a linked worktree this
    /// is the worktree's own directory, **not** the main checkout — which
    /// is why `repo_root` cannot identify a family of sibling worktrees
    /// and `common_dir` exists.
    pub repo_root: PathBuf,
    /// The git directory shared by every worktree of one repository:
    /// `<main-checkout>/.git`, the same value from the main checkout and
    /// from each `git worktree add` sibling. Two resources agreeing here
    /// are in one repository's worktree family (HORO-1511).
    ///
    /// Always absolute. Git prints this relative to the directory it was
    /// asked from in a main checkout (a bare `.git`) and absolute in a
    /// linked worktree, so the probe resolves it against `repo_root`
    /// before recording it — a stored `.git` would be the same string for
    /// every unrelated repository on the machine, and grouping on it
    /// would merge them all into one family.
    ///
    /// Identity, not authority: nothing may become executable because of
    /// what else shares this directory.
    pub common_dir: PathBuf,
    pub dirty: bool,
    pub untracked: bool,
    /// `true` when `repo_root` is a `git worktree add` sibling rather than
    /// the main checkout — equivalently, when this resource's git
    /// directory is not `common_dir` itself.
    pub worktree: bool,
}

/// Bound on how many provenance notes an [`Evidence`] retains in
/// `sources`.
const MAX_SOURCES: usize = 8;

/// Everything one detector observed about one resource at one point in
/// time.
///
/// This ticket (HORO-948) only ever populates the discovery-stage probe
/// fields (`logical_bytes`, `reclaimable_bytes`, `last_modified`,
/// `last_accessed`) plus the static `regenerability`/`recoverability`/
/// `native_cleanup` judgments. The four correlation fields
/// (`open_by_process`, `process_cwd_match`, `git_state`, `tool_liveness`)
/// are ALWAYS `ProbeOutcome::Unavailable(ProbeReason::NotAttempted)` here —
/// [`crate::evidence::correlate`] (HORO-949) is responsible for actually
/// attempting that correlation and filling these in via
/// [`crate::evidence::correlate::merge_into`]. This is what keeps a
/// freshly-discovered `Evidence` from ever reporting
/// [`Completeness::Complete`] before correlation runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub resource: ResourceId,
    pub fingerprint: ResourceFingerprint,
    pub detector: DetectorId,
    pub logical_bytes: ProbeOutcome<u64>,
    /// Physical (on-disk block, `st_blocks * 512`) size, summed by the same
    /// bounded walk as `logical_bytes` (HORO-2360). `None` when the resource
    /// was not walked (Docker figures, executor revalidation) or the
    /// platform reports no block counts. An UPPER BOUND on what deleting
    /// frees (APFS clones, hardlinks outside the resource and local
    /// snapshots can make the real gain smaller). Report-only: never read by
    /// classify, the planner, the executor or Autopilot (ADR-0001 §19). It
    /// shares `reclaimable_bytes_is_lower_bound` with the walk that produced
    /// it; a future producer from a different source must not lean on that
    /// flag.
    pub physical_bytes: Option<u64>,
    pub reclaimable_bytes: ProbeOutcome<u64>,
    /// `true` when `reclaimable_bytes` (and `logical_bytes`, which shares
    /// the same estimate for every detector that sets this) is a truthful
    /// lower bound rather than a settled measurement — i.e. the
    /// size-estimate walk that produced it stopped early on
    /// [`crate::detectors::SizeEstimate`]'s own entry/time budget
    /// (HORO-1016) rather than exhausting the subtree. Set directly from
    /// that typed signal at discovery/revalidation time — never derived by
    /// string-sniffing `sources`/`SizeEstimate::lower_bound_note`. Purely a
    /// display/reporting concern: `policy::classify()` must never read
    /// this field (see the `classify()`-invariance regression test in
    /// `src/policy/engine.rs`'s test module).
    pub reclaimable_bytes_is_lower_bound: bool,
    pub last_modified: ProbeOutcome<SystemTime>,
    pub last_accessed: ProbeOutcome<SystemTime>,
    pub regenerability: Regenerability,
    pub recoverability: Recoverability,
    pub native_cleanup: NativeCleanup,
    // Correlation fields — HORO-948 always sets these to `NotAttempted`;
    // `crate::evidence::correlate` (HORO-949) fills them in.
    pub open_by_process: ProbeOutcome<Vec<ProcessRef>>,
    pub process_cwd_match: ProbeOutcome<Vec<ProcessRef>>,
    /// `Observed(None)` means the probe ran successfully and determined
    /// the resource is genuinely not inside a git working tree — a
    /// legitimate, complete answer, not a missing one. Only
    /// `Unavailable(reason)` means the probe itself failed. See
    /// [`crate::evidence::correlate::GitProbe`].
    pub git_state: ProbeOutcome<Option<GitState>>,
    pub tool_liveness: ProbeOutcome<bool>,
    /// What Docker stated about this object's lifecycle, for the resource
    /// kinds Docker owns (HORO-1544). `None` for every other kind — which
    /// is a statement that the concept does not apply, not that the facts
    /// are unknown; a Docker resource whose facts are unknown carries
    /// `Some(DockerLifecycle::unknown(reason))` instead.
    ///
    /// A kind-specific field on the shared struct, following
    /// [`Self::git_state`]'s precedent: `tool_liveness` is the only
    /// tool-shaped signal the generic correlation layer can produce, and it
    /// answers a question about the daemon rather than about the object.
    /// Whether *this* container is running is not derivable from it.
    pub docker_lifecycle: Option<DockerLifecycle>,
    /// HORO-1825 §4.3: whether a recognized hook/daemon/LaunchAgent config
    /// or a running process references a file inside this resource.
    /// Populated for every [`ResourceLocator::Path`] resource;
    /// `Unavailable(ProbeReason::NotAttempted)` for a
    /// [`ResourceLocator::Tool`] resource, which has no path for the
    /// probe to examine.
    pub executable_dependency: ProbeOutcome<ExecutableDependencyReport>,
    /// HORO-1824 §4.2: Cargo's own config-resolved target-dir identity and
    /// ownership scope. `Some(_)` only for [`ResourceKind::CargoTargetDir`]
    /// — `None` for every other kind, meaning "the concept does not
    /// apply" (same convention as [`Self::docker_lifecycle`]), never
    /// "unknown". `Some(Unavailable(_))` is the fail-closed shape for a
    /// `cargo metadata` resolver that is absent, timed out, or failed —
    /// see [`crate::detectors::cargo::resolve_cargo_target_scope`].
    pub managed_ownership: Option<ProbeOutcome<crate::ownership::OwnershipEvidence>>,
    pub cargo_target_scope: Option<ProbeOutcome<CargoTargetScope>>,
    /// HORO-2359: Config protective markers (`.ca-keep`, owner receipt) found
    /// on the resource. `Some(_)` only for [`ResourceKind::CargoTargetDir`];
    /// `None` means the check does not apply to the kind. It is veto-only
    /// evidence (ADR-0001 §18): it can move a candidate to ASK or PROTECTED and
    /// never toward AUTO_SAFE. Deliberately NOT part of `required_evidence`: a
    /// directory with no marker is the normal case, and absence must not turn
    /// every candidate into an ASK. A `None` on a Cargo target is treated as
    /// unverified by `classify`, so a code path that forgets the probe fails
    /// closed.
    pub config_markers: Option<ProbeOutcome<super::protective_marker::ConfigMarkers>>,
    pub collected_at: SystemTime,
    /// Bounded provenance notes (capped at `MAX_SOURCES` entries).
    pub sources: Vec<String>,
}

impl Evidence {
    /// Push a provenance note, silently dropping it once `sources` has
    /// reached `MAX_SOURCES` — provenance is advisory context, not a
    /// field callers should rely on being exhaustive.
    pub fn push_source(&mut self, note: impl Into<String>) {
        if self.sources.len() < MAX_SOURCES {
            self.sources.push(note.into());
        }
    }

    /// Derived, never stored: compares each relevant field's
    /// [`ProbeOutcome`] against [`ResourceKind::required_evidence`] for
    /// this resource's kind. Any required field that is `Unavailable` is
    /// "missing".
    pub fn completeness(&self) -> Completeness {
        let mut missing = Vec::new();
        for field in self.resource.kind.required_evidence() {
            let observed = match field {
                EvidenceField::LogicalBytes => self.logical_bytes.is_observed(),
                EvidenceField::ReclaimableBytes => self.reclaimable_bytes.is_observed(),
                EvidenceField::LastModified => self.last_modified.is_observed(),
                EvidenceField::OpenByProcess => self.open_by_process.is_observed(),
                EvidenceField::ProcessCwdMatch => self.process_cwd_match.is_observed(),
                EvidenceField::GitState => self.git_state.is_observed(),
                EvidenceField::ToolLiveness => self.tool_liveness.is_observed(),
                EvidenceField::ExecutableDependency => self.executable_dependency.is_observed(),
                // `None` (the "does not apply" shape for a non-Cargo kind)
                // is never reached here because `TargetOwnership` is only
                // ever in `required_evidence()` for `CargoTargetDir`,
                // which always populates `Some(_)` — see
                // `crate::detectors::cargo::CargoDetector` and
                // `crate::executor::build_fresh_evidence`. Treat a `None`
                // defensively as NOT observed (fail closed) rather than
                // panicking or silently passing.
                EvidenceField::TargetOwnership => matches!(
                    &self.cargo_target_scope,
                    Some(outcome) if outcome.is_observed()
                ),
            };
            if !observed {
                missing.push(*field);
            }
        }

        if missing.is_empty() {
            Completeness::Complete
        } else if missing.len() == self.resource.kind.required_evidence().len() {
            Completeness::Failed
        } else {
            Completeness::Partial { missing }
        }
    }

    /// Advisory-only confidence, derived from [`Evidence::completeness`].
    /// NOT consumed by the policy layer (future ticket) — this exists to
    /// give a human/LLM explanation something short to point at.
    pub fn confidence(&self) -> Confidence {
        match self.completeness() {
            Completeness::Complete => Confidence::High,
            Completeness::Partial { missing } if missing.len() <= 1 => Confidence::Medium,
            _ => Confidence::Low,
        }
    }
}

/// Derived completeness of one [`Evidence`] record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completeness {
    Complete,
    Partial { missing: Vec<EvidenceField> },
    Failed,
}

/// Advisory confidence level derived from [`Completeness`]. Explain-text
/// only, never consumed by policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::probe::ProbeReason;

    /// Compile-time guard in both directions. The `match` is exhaustive, so
    /// adding a variant to [`ResourceKind`] without adding it to
    /// [`ResourceKind::ALL`] fails to build here — which matters because
    /// [`ResourceKind::from_tag`] searches `ALL`, so a missing entry would
    /// silently make the new kind unparseable (and therefore impossible to
    /// name in an Autopilot allowlist) rather than loudly wrong. The length
    /// assertion catches the opposite mistake: an entry in `ALL` for a
    /// variant that no longer exists, or a duplicate.
    #[test]
    fn all_lists_every_variant_exactly_once_in_declaration_order() {
        for (index, kind) in ResourceKind::ALL.iter().enumerate() {
            let expected_index = match kind {
                ResourceKind::ManagedGenerated => 0,
                ResourceKind::XcodeDerivedData => 1,
                ResourceKind::HomebrewCache => 2,
                ResourceKind::CargoTargetDir => 3,
                ResourceKind::CargoRegistryCache => 4,
                ResourceKind::NodeModules => 5,
                ResourceKind::NodePackageManagerCache => 6,
                ResourceKind::DockerBuildCache => 7,
                ResourceKind::DockerImage => 8,
                ResourceKind::DockerContainer => 9,
                ResourceKind::DockerVolume => 10,
                ResourceKind::PipCache => 11,
                ResourceKind::UvCache => 12,
                ResourceKind::GoBuildCache => 13,
                ResourceKind::GoModuleCache => 14,
                ResourceKind::GradleCache => 15,
                ResourceKind::MavenLocalRepository => 16,
                ResourceKind::SwiftPackageManagerCache => 17,
                ResourceKind::SwiftPackageManagerBuildDir => 18,
                ResourceKind::ManagedCargoLibrary => 19,
                ResourceKind::Unknown => 20,
            };
            assert_eq!(
                index,
                expected_index,
                "{} is at index {index} of ResourceKind::ALL, expected {expected_index}",
                kind.tag()
            );
        }
        assert_eq!(
            ResourceKind::ALL.len(),
            21,
            "ResourceKind::ALL has gained, lost, or duplicated an entry"
        );
    }

    #[test]
    fn every_variant_round_trips_through_its_tag() {
        for kind in ResourceKind::ALL {
            assert_eq!(
                ResourceKind::from_tag(kind.tag()),
                Some(*kind),
                "tag {:?} did not round-trip",
                kind.tag()
            );
        }
    }

    #[test]
    fn managed_resource_predicate_does_not_cover_ordinary_cargo_targets() {
        assert!(ResourceKind::ManagedGenerated.is_managed_resource());
        assert!(ResourceKind::ManagedCargoLibrary.is_managed_resource());
        assert!(!ResourceKind::CargoTargetDir.is_managed_resource());
        assert!(!ResourceKind::CargoRegistryCache.is_managed_resource());
    }

    /// `from_tag` is the parser an Autopilot allowlist is built through, so
    /// near-misses must fail rather than resolve to a neighbouring kind.
    #[test]
    fn from_tag_rejects_near_misses_rather_than_guessing() {
        for near_miss in [
            "",
            " cargo_target_dir",
            "cargo_target_dir ",
            "cargo_target",
            "cargo-target-dir",
            "CARGO_TARGET_DIR",
            "CargoTargetDir",
            "cargo_target_dirs",
            "not_a_kind",
        ] {
            assert_eq!(
                ResourceKind::from_tag(near_miss),
                None,
                "{near_miss:?} must not parse as a resource kind"
            );
        }
    }

    fn base_evidence(kind: ResourceKind) -> Evidence {
        Evidence {
            resource: ResourceId::new(kind, ResourceLocator::Path(PathBuf::from("/tmp/x"))),
            fingerprint: ResourceFingerprint {
                dev_ino: None,
                mtime: None,
                tool_revision: None,
            },
            detector: DetectorId("test"),
            logical_bytes: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            physical_bytes: None,
            reclaimable_bytes: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            reclaimable_bytes_is_lower_bound: false,
            last_modified: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            last_accessed: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            regenerability: Regenerability::Unknown,
            recoverability: Recoverability::Irreversible,
            native_cleanup: NativeCleanup::Unsupported,
            open_by_process: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            process_cwd_match: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            git_state: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            tool_liveness: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            docker_lifecycle: None,
            executable_dependency: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            managed_ownership: None,
            cargo_target_scope: None,
            config_markers: None,
            collected_at: SystemTime::UNIX_EPOCH,
            sources: Vec::new(),
        }
    }

    #[test]
    fn resource_id_display_is_stable_kind_colon_locator() {
        let id = ResourceId::new(
            ResourceKind::CargoTargetDir,
            ResourceLocator::Path(PathBuf::from("/Users/x/proj/target")),
        );
        assert_eq!(id.to_string(), "cargo_target_dir:/Users/x/proj/target");
    }

    #[test]
    fn resource_id_display_for_tool_locator() {
        let id = ResourceId::new(
            ResourceKind::DockerBuildCache,
            ResourceLocator::Tool {
                tool: OwningTool::Docker,
                id: "abc123".to_string(),
            },
        );
        assert_eq!(id.to_string(), "docker_build_cache:docker:abc123");
    }

    #[test]
    fn resource_id_equality_and_hash_ignore_source_project_root() {
        // HORO-1019 regression: two different raw `--project-root`
        // spellings of the same physical directory must not defeat
        // dedup in a HashSet<ResourceId>/HashMap<ResourceId, _> —
        // source_project_root is provenance metadata, not identity.
        let id_a = ResourceId::new(
            ResourceKind::CargoTargetDir,
            ResourceLocator::Path(PathBuf::from("/tmp/proj/target")),
        )
        .with_source_project_root(PathBuf::from("/tmp/proj"));
        let id_b = ResourceId::new(
            ResourceKind::CargoTargetDir,
            ResourceLocator::Path(PathBuf::from("/tmp/proj/target")),
        )
        .with_source_project_root(PathBuf::from("/tmp/proj/../proj"));

        assert_ne!(
            id_a.source_project_root, id_b.source_project_root,
            "test fixture must exercise genuinely different source_project_root strings"
        );
        assert_eq!(id_a, id_b);

        let mut set = std::collections::HashSet::new();
        set.insert(id_a);
        set.insert(id_b);
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn discovery_stage_evidence_with_no_correlation_is_never_complete() {
        // Discovery stage: only logical_bytes observed, everything else
        // (including all four correlation fields) is NotAttempted.
        let mut evidence = base_evidence(ResourceKind::CargoTargetDir);
        evidence.logical_bytes = ProbeOutcome::Observed(1024);

        match evidence.completeness() {
            Completeness::Complete => panic!("discovery-stage evidence must never be Complete"),
            Completeness::Partial { missing } => {
                assert!(missing.contains(&EvidenceField::OpenByProcess));
                assert!(missing.contains(&EvidenceField::GitState));
            }
            Completeness::Failed => {}
        }
        assert_eq!(evidence.confidence(), Confidence::Low);
    }

    #[test]
    fn fully_observed_evidence_is_complete_and_high_confidence() {
        let mut evidence = base_evidence(ResourceKind::CargoTargetDir);
        evidence.logical_bytes = ProbeOutcome::Observed(1024);
        evidence.reclaimable_bytes = ProbeOutcome::Observed(1024);
        evidence.last_modified = ProbeOutcome::Observed(SystemTime::UNIX_EPOCH);
        evidence.open_by_process = ProbeOutcome::Observed(Vec::new());
        evidence.process_cwd_match = ProbeOutcome::Observed(Vec::new());
        // `Observed(None)` — "determined this isn't a git repo" — is a
        // fully-observed answer, not a missing one.
        evidence.git_state = ProbeOutcome::Observed(None);
        evidence.tool_liveness = ProbeOutcome::Observed(true);
        evidence.executable_dependency =
            ProbeOutcome::Observed(ExecutableDependencyReport::empty());
        evidence.cargo_target_scope = Some(ProbeOutcome::Observed(CargoTargetScope {
            resolved_target: PathBuf::from("/tmp/x"),
            resolved_build_dir: None,
            workspace_root: PathBuf::from("/tmp"),
            scope: TargetScope::Local,
            is_direct_locator: true,
        }));

        assert_eq!(evidence.completeness(), Completeness::Complete);
        assert_eq!(evidence.confidence(), Confidence::High);
    }

    /// HORO-1824 §5: `TargetOwnership` is required for `CargoTargetDir`
    /// specifically. A `None` (the "kind does not apply" shape) must be
    /// read as NOT observed, never silently skipped — otherwise a
    /// detector bug that forgot to populate the field on a Cargo resource
    /// would be invisible to `completeness()`.
    #[test]
    fn missing_cargo_target_scope_on_cargo_kind_is_not_observed() {
        let mut evidence = base_evidence(ResourceKind::CargoTargetDir);
        evidence.logical_bytes = ProbeOutcome::Observed(1024);
        evidence.reclaimable_bytes = ProbeOutcome::Observed(1024);
        evidence.last_modified = ProbeOutcome::Observed(SystemTime::UNIX_EPOCH);
        evidence.open_by_process = ProbeOutcome::Observed(Vec::new());
        evidence.process_cwd_match = ProbeOutcome::Observed(Vec::new());
        evidence.git_state = ProbeOutcome::Observed(None);
        evidence.executable_dependency =
            ProbeOutcome::Observed(ExecutableDependencyReport::empty());
        assert!(evidence.cargo_target_scope.is_none());

        match evidence.completeness() {
            Completeness::Partial { missing } => {
                assert_eq!(missing, vec![EvidenceField::TargetOwnership]);
            }
            other => panic!("expected Partial{{[TargetOwnership]}}, got {other:?}"),
        }
    }

    #[test]
    fn non_daemon_tool_kinds_reach_complete_despite_tool_liveness_unavailable() {
        // Cargo/Node/Homebrew have no persistent daemon, so tool_liveness is
        // structurally always Unavailable(ToolNotRunning) for them (see
        // crate::evidence::correlate::tool_liveness). required_evidence()
        // must exclude ToolLiveness for these kinds so Complete stays
        // reachable — otherwise AUTO_SAFE would be unreachable for them.
        for kind in [
            ResourceKind::CargoTargetDir,
            ResourceKind::CargoRegistryCache,
            ResourceKind::NodeModules,
            ResourceKind::NodePackageManagerCache,
            ResourceKind::HomebrewCache,
        ] {
            let mut evidence = base_evidence(kind);
            evidence.logical_bytes = ProbeOutcome::Observed(1024);
            evidence.reclaimable_bytes = ProbeOutcome::Observed(1024);
            evidence.last_modified = ProbeOutcome::Observed(SystemTime::UNIX_EPOCH);
            evidence.open_by_process = ProbeOutcome::Observed(Vec::new());
            evidence.process_cwd_match = ProbeOutcome::Observed(Vec::new());
            evidence.git_state = ProbeOutcome::Observed(None);
            evidence.tool_liveness = ProbeOutcome::Unavailable(ProbeReason::ToolNotRunning);
            evidence.executable_dependency =
                ProbeOutcome::Observed(ExecutableDependencyReport::empty());
            if kind == ResourceKind::CargoTargetDir {
                evidence.cargo_target_scope = Some(ProbeOutcome::Observed(CargoTargetScope {
                    resolved_target: PathBuf::from("/tmp/x"),
                    resolved_build_dir: None,
                    workspace_root: PathBuf::from("/tmp"),
                    scope: TargetScope::Local,
                    is_direct_locator: true,
                }));
            }

            assert_eq!(
                evidence.completeness(),
                Completeness::Complete,
                "{kind:?} should reach Complete with tool_liveness Unavailable(ToolNotRunning)"
            );
        }
    }

    #[test]
    fn evidence_with_nothing_observed_is_failed_completeness() {
        let evidence = base_evidence(ResourceKind::CargoTargetDir);
        assert_eq!(evidence.completeness(), Completeness::Failed);
        assert_eq!(evidence.confidence(), Confidence::Low);
    }

    #[test]
    fn push_source_is_capped_at_max_sources() {
        let mut evidence = base_evidence(ResourceKind::CargoTargetDir);
        for i in 0..20 {
            evidence.push_source(format!("note-{i}"));
        }
        assert_eq!(evidence.sources.len(), MAX_SOURCES);
    }

    #[test]
    fn unknown_kind_regenerability_is_unknown() {
        assert_eq!(
            ResourceKind::Unknown.regenerability(),
            Regenerability::Unknown
        );
        assert_eq!(ResourceKind::Unknown.owning_tool(), OwningTool::None);
    }
}

/// Tests for the opaque fingerprint token codec (HORO-1051). Kept as its
/// own module so the round-trip/`authorize` interaction tests — which pull
/// in `crate::policy` and touch real files on disk — stay separate from
/// `mod tests` above's pure in-memory `Evidence` fixtures.
#[cfg(test)]
mod fingerprint_token_tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use crate::policy::approval::authorize;
    use crate::policy::{PolicyClass, PolicyDecision, ReasonCode, UserConsent};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glomeris-fp-token-{prefix}-{}-{}-{}",
            std::process::id(),
            nanos,
            n
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// Builds a [`ResourceFingerprint`] from a REAL file on disk (never a
    /// hand-built/fabricated value), with its mtime explicitly set to a
    /// timestamp carrying sub-second precision — a codec that silently
    /// rounds `mtime` to whole seconds must fail every test that uses this
    /// helper with a non-zero `nanos`.
    fn real_file_fingerprint(dir: &std::path::Path, name: &str, nanos: u32) -> ResourceFingerprint {
        let path = dir.join(name);
        fs::write(&path, b"hello fingerprint token").expect("write temp file");

        let mtime = SystemTime::UNIX_EPOCH + Duration::new(1_725_000_000, nanos);
        let file = fs::File::open(&path).expect("open temp file");
        file.set_modified(mtime).expect("set mtime");

        // Use the SAME producers real evidence-collection uses
        // (`discovery_evidence` in `src/detectors/mod.rs`) rather than
        // re-deriving dev/ino/mtime by hand, so this test proves the codec
        // round-trips what production actually emits. `tool_revision` has
        // no real-file source, so it's the one deliberately fabricated
        // field — included to exercise that branch of the codec.
        ResourceFingerprint {
            dev_ino: crate::detectors::dev_ino_fingerprint(&path),
            mtime: crate::detectors::probe_mtime(&path).observed().copied(),
            tool_revision: Some("v1.2.3-real".to_string()),
        }
    }

    /// AC 1: round-trip over a fingerprint derived from a real temp-dir
    /// file, precise enough (explicit sub-second mtime) to expose a lossy
    /// encoding.
    #[test]
    fn round_trip_preserves_real_file_fingerprint_exactly() {
        let dir = unique_temp_dir("roundtrip");
        let fp = real_file_fingerprint(&dir, "resource.bin", 123_456_789);
        assert_ne!(
            fp.mtime
                .unwrap()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos(),
            0,
            "test fixture must carry real sub-second mtime precision"
        );

        let token = encode_fingerprint_token(&fp);
        let decoded = decode_fingerprint_token(&token).expect("token should decode");

        assert_eq!(
            decoded, fp,
            "decoded fingerprint must equal the original real-file fingerprint \
             bit-for-bit, including sub-second mtime precision"
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// AC 2: decoding then re-encoding a token must reproduce a
    /// byte-identical token to encoding the original fingerprint directly.
    #[test]
    fn decode_then_reencode_matches_direct_encode() {
        let dir = unique_temp_dir("stability");
        let fp = real_file_fingerprint(&dir, "resource.bin", 555_555_555);

        let token = encode_fingerprint_token(&fp);
        let decoded = decode_fingerprint_token(&token).expect("token should decode");
        let re_encoded = encode_fingerprint_token(&decoded);

        assert_eq!(
            re_encoded, token,
            "re-encoding a decoded fingerprint must reproduce the original token exactly"
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// AC 3 — the property that actually matters: `authorize()` must
    /// behave identically whether given the original fingerprint or one
    /// that went through encode -> decode, both when it matches consent
    /// (authorizes) and when it doesn't (refuses). A token that is merely
    /// "structurally similar" but not a true substitute would fail this.
    #[test]
    fn authorize_treats_decoded_fingerprint_as_real_substitute() {
        let dir = unique_temp_dir("authorize");
        let fp = real_file_fingerprint(&dir, "resource.bin", 987_654_321);
        let other_fp = real_file_fingerprint(&dir, "other.bin", 111);

        let token = encode_fingerprint_token(&fp);
        let decoded = decode_fingerprint_token(&token).expect("token should decode");
        assert_eq!(decoded, fp);

        let resource = ResourceId::new(
            ResourceKind::CargoTargetDir,
            ResourceLocator::Path(dir.join("resource.bin")),
        );
        let consent = UserConsent::new(resource.clone(), fp.clone(), SystemTime::UNIX_EPOCH);
        let decision = || PolicyDecision {
            resource: resource.clone(),
            class: PolicyClass::Ask,
            reasons: vec![ReasonCode::EvidenceFreshAndComplete],
            evidence_collected_at: SystemTime::UNIX_EPOCH,
            evaluated_at: SystemTime::UNIX_EPOCH,
            policy_version: 1,
        };

        // Matching case: original and decoded fingerprints must both
        // authorize against the same consent.
        let approval_with_original = authorize(decision(), fp.clone(), Some(&consent));
        let approval_with_decoded = authorize(decision(), decoded, Some(&consent));
        assert!(approval_with_original.is_some());
        assert!(approval_with_decoded.is_some());

        // Non-matching case: a decoded fingerprint for a *different* real
        // file must refuse authorization exactly like the original
        // `other_fp` would — proving the decoded value isn't just always
        // "close enough" to pass.
        let other_token = encode_fingerprint_token(&other_fp);
        let other_decoded = decode_fingerprint_token(&other_token).expect("token should decode");
        let approval_with_original_mismatch = authorize(decision(), other_fp, Some(&consent));
        let approval_with_decoded_mismatch = authorize(decision(), other_decoded, Some(&consent));
        assert!(approval_with_original_mismatch.is_none());
        assert!(approval_with_decoded_mismatch.is_none());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn all_none_fingerprint_round_trips_and_reports_no_token_worthy_data() {
        let fp = ResourceFingerprint {
            dev_ino: None,
            mtime: None,
            tool_revision: None,
        };
        let token = encode_fingerprint_token(&fp);
        let decoded = decode_fingerprint_token(&token).expect("token should decode");
        assert_eq!(decoded, fp);
    }

    #[test]
    fn decode_rejects_malformed_tokens() {
        assert!(decode_fingerprint_token("not-a-token").is_err());
        assert!(decode_fingerprint_token("v1:zz").is_err());
        assert!(decode_fingerprint_token("v1:0").is_err());
        assert!(decode_fingerprint_token("v2:00").is_err());
        assert!(decode_fingerprint_token("v1:").is_err());
    }
}
