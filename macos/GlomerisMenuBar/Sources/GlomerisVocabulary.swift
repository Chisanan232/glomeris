//
//  GlomerisVocabulary.swift
//  GlomerisMenuBar
//
//  HORO-1306: the single place where a token the Rust CLI emitted is
//  turned into wording a human can read.
//
//  Before this ticket every popover section interpolated raw CLI tokens
//  straight into its labels — "Disk: PRESSURED", "Policy:
//  UNKNOWN_INCOMPLETE", "Completeness: partial". Those are the Rust
//  enum tags, and they are correct; they are simply not English. This
//  file holds one lookup table per vocabulary the CLI emits, so the same
//  token reads the same way in every section and the wording cannot
//  drift section by section (the same reason HORO-1311 centralises CLI
//  command metadata).
//
//  ============================================================================
//  WHY THIS IS NOT POLICY IN SWIFT
//  ============================================================================
//  The standing project rule (GlomerisMenuBarApp.swift) forbids policy
//  classification in this target. This file does not classify anything.
//  It is a `String` -> wording table: it is handed a token that Rust has
//  ALREADY decided and returns display copy for it. It cannot participate
//  in a decision, and three properties of the file are what make that
//  checkable rather than merely asserted:
//
//    1. It imports Foundation only — no SwiftUI, so it cannot construct a
//       control, and no AppKit, so it cannot touch the filesystem.
//    2. It never mentions `policyLabel`/`policy_label`. Every function
//       takes an anonymous `token: String`. A `String` -> copy table does
//       not know, and cannot ask, whether the string it was handed came
//       from the policy field, the pressure field, or a test literal. That
//       decoupling is the point: the `switch`es below are switches over
//       wording, not over authority.
//    3. It contains no button, no enablement, no argument construction and
//       no reference to `executable`/`requiresConfirmation` — the two
//       fields that DO gate behaviour, and that stay where they already
//       are, in CandidateDetailView.
//
//  `scripts/check-no-policy-label-branching.sh` enforces all three
//  mechanically, as a dedicated extra check for this file. That check ADDS
//  a constraint; it does not relax the existing repo-wide one.
//
//  ============================================================================
//  THREE SEPARATE AXES — DO NOT MERGE THEM
//  ============================================================================
//  This ticket's design principles call out three concepts that must stay
//  visually and semantically distinct:
//
//    * storage impact / opportunity  — how much space is at stake
//    * policy / safety class         — what Glomeris is allowed to do
//    * evidence confidence           — how well we actually know
//
//  They are independent. A large AUTO_SAFE resource is a big opportunity,
//  not a big risk. A small PROTECTED resource is still protected. High
//  confidence in a PROTECTED classification does not make it cleanable.
//  Accordingly:
//
//    * `storageImpact(...)` returns tone `.neutral` for EVERY size, so a
//      number can never colour itself into a safety claim. There is a test
//      for this.
//    * each axis has its own `axis` string, its own symbol family and its
//      own tone scale, so two axes never render as the same chip.
//
//  ============================================================================
//  TOKEN COVERAGE, AND AN AC CORRECTION
//  ============================================================================
//  Every table below is written against the Rust source, not against the
//  ticket text, and every table has an explicit fallback for a token this
//  build has never seen (a newer CLI, or a corrupted field). The fallback
//  always reads as "unrecognised" and never as "fine" — a token we cannot
//  explain must not be presented as reassurance.
//
//  This matters concretely: HORO-1306's AC #2 asks for human wording for
//  "HEALTHY/WARN/CRITICAL", but `PressureState` (`src/monitor/pressure.rs`)
//  has FIVE variants — `HEALTHY`, `WARN`, `PRESSURED`, `CRITICAL`,
//  `EMERGENCY`. Wording only the three the AC names would have left
//  `PRESSURED` and `EMERGENCY` leaking raw tokens into the primary line of
//  the one panel whose job is to be readable at a glance, and `EMERGENCY`
//  is the most urgent state there is. All five are covered here.
//
//  Sources of truth for each table:
//    pressure        `src/monitor/pressure.rs`        PressureState::as_str
//    policy          `src/reporting/policy_label.rs`  PolicyLabel::as_str
//    completeness    `src/reporting/dto.rs`           completeness_tag
//    confidence      `src/reporting/dto.rs`           confidence_tag
//    regenerability  `src/reporting/dto.rs`           regenerability_tag
//    reasons         `src/policy/class.rs`            ReasonCode::as_str
//    kinds           `src/evidence/model.rs`          ResourceKind::tag
//    outcomes        `src/reporting/dto.rs`           ExecuteReport::outcome
//    refusals        `src/reporting/dto.rs`           ExecuteRefusalReport::reason
//    audit source    `src/monitor/persistence.rs`     AuditRecord::source
//    alert answers   `src/monitor/episode.rs`          EpisodeResponse::as_str
//    refused answers `src/monitor/episode.rs`          EpisodeRejection::as_str
//    worktree activity `src/workspace/group.rs`      ActivityState::tag
//    publish state   `src/workspace/branch.rs`        UpstreamState::tag
//    merge state     `src/workspace/branch.rs`        MergedState::tag
//

import Foundation

/// Visual weight for a badge. A tone is a rendering hint chosen by the
/// wording table below — never a judgment made here, and never the only
/// carrier of meaning: every badge that has a tone also renders a distinct
/// symbol and a plain-language title, so the same information survives
/// greyscale, colour-blindness and VoiceOver (this ticket's "colour is
/// never the sole indication of state").
///
/// `guarded` exists deliberately and is not a synonym for `critical`.
/// PROTECTED is not an error or a warning — it is the system working, and
/// colouring it red would teach a user that Glomeris is broken every time
/// it correctly refuses to touch their Terraform state.
enum GlomerisTone: String, Equatable, CaseIterable {
    case positive
    case neutral
    case caution
    case warning
    case critical
    case guarded
    case unknown
}

/// One CLI token and the wording this app shows for it.
///
/// `token` is kept verbatim so the raw value stays available as secondary
/// / advanced detail — a user should not need documentation to read the
/// primary meaning, but someone debugging against `--json` output or a
/// Jira ticket must still be able to see exactly what the CLI said.
struct GlomerisTerm: Equatable {
    /// The verbatim token the CLI emitted.
    let token: String
    /// Which vocabulary this token belongs to, e.g. "Safety". Used as the
    /// VoiceOver prefix so a badge reads as "Safety: Asks first" rather
    /// than a bare adjective with no subject.
    let axis: String
    /// Plain-language primary wording. Short enough for a chip.
    let title: String
    /// One sentence of explanation, shown as secondary text or a tooltip.
    let explanation: String
    /// SF Symbol name, or `nil` for vocabularies rendered as prose rather
    /// than as chips (reasons, resource kinds).
    let symbolName: String?
    let tone: GlomerisTone

    /// What VoiceOver reads for a badge. The raw token is deliberately
    /// absent: it is rendered as its own adjacent `Text`, so it is already
    /// reachable as a separate element instead of being read out in the
    /// middle of every single chip.
    var accessibilityLabel: String {
        "\(axis): \(title). \(explanation)"
    }
}

/// Lookup tables from CLI token to display wording. See the file header
/// for why a `switch` here is not policy logic.
enum GlomerisVocabulary {
    // MARK: - Disk pressure (`status --json` -> `pressure_state`)

    static let pressureAxis = "Disk space"

    /// All five `PressureState` variants, ascending in urgency. See the
    /// file header's note on HORO-1306 AC #2 naming only three of them.
    static func pressure(_ token: String) -> GlomerisTerm {
        switch token {
        case "HEALTHY":
            return term(
                token, pressureAxis, "Plenty of room",
                "Free space is comfortably above the warning threshold.",
                "checkmark.circle.fill", .positive
            )
        case "WARN":
            return term(
                token, pressureAxis, "Filling up",
                "Free space has crossed the first threshold. Worth a look, not urgent.",
                "exclamationmark.circle.fill", .caution
            )
        case "PRESSURED":
            return term(
                token, pressureAxis, "Running low",
                "Little enough free space that builds and installs may start to struggle.",
                "exclamationmark.triangle.fill", .warning
            )
        case "CRITICAL":
            return term(
                token, pressureAxis, "Critically low",
                "Very little free space left. Tools are likely to fail soon.",
                "exclamationmark.octagon.fill", .critical
            )
        case "EMERGENCY":
            return term(
                token, pressureAxis, "Out of space",
                "Effectively no free space. Writes can fail anywhere on the system.",
                "xmark.octagon.fill", .critical
            )
        default:
            return unrecognised(
                token, pressureAxis, "Unrecognised disk state",
                "The CLI reported a disk state this app has no wording for."
            )
        }
    }

    // MARK: - Safety class (`policy_label`)

    static let safetyAxis = "Safety"

    /// Wording for the five `PolicyLabel` values. Every sentence describes
    /// what Rust has already decided; none of it is a decision taken here,
    /// and nothing in this app reads these strings back to gate an action.
    ///
    /// Four of the five are safety judgements. `NOT_POLICY_GOVERNED`
    /// (HORO-1468) is not one — see its case below — and it appears only in
    /// the history section, never on a candidate row, because the CLI only
    /// ever writes it to the audit log.
    static func safety(_ token: String) -> GlomerisTerm {
        switch token {
        case "AUTO_SAFE":
            return term(
                token, safetyAxis, "Safe to reclaim",
                "Evidence shows a tool can recreate this and nothing is using it, "
                    + "so Glomeris can reclaim it without asking.",
                "checkmark.shield.fill", .positive
            )
        case "ASK":
            return term(
                token, safetyAxis, "Asks first",
                "Probably fine, but not provable without you, so Glomeris will "
                    + "always ask before touching it.",
                "hand.raised.fill", .caution
            )
        case "PROTECTED":
            return term(
                token, safetyAxis, "Protected",
                "Evidence says this is not recreatable or is in use. Glomeris "
                    + "refuses to clean it, and you cannot override that here.",
                "lock.shield.fill", .guarded
            )
        case "UNKNOWN_INCOMPLETE":
            return term(
                token, safetyAxis, "Not enough evidence",
                "A measurement did not finish, went stale, or failed, so no "
                    + "safety judgement was reached. Treated as off-limits until it is.",
                "questionmark.circle.fill", .unknown
            )
        case "NOT_POLICY_GOVERNED":
            // Deliberately toneless. The other four answer "may Glomeris
            // touch your resource?"; this one says the row is not about a
            // resource of yours at all — Glomeris cleaned up a file it wrote
            // itself, so there was nothing for the safety rules to judge.
            // `.positive` would read as a safety clearance that never
            // happened, and `.unknown` would claim a measurement stalled.
            return term(
                token, safetyAxis, "Glomeris's own file",
                "Not one of your resources: Glomeris removed a file it wrote "
                    + "itself, so its safety rules were never involved.",
                "gearshape.fill", .neutral
            )
        default:
            return unrecognised(
                token, safetyAxis, "Unrecognised safety class",
                "The CLI reported a safety class this app has no wording for. "
                    + "Treat it as off-limits."
            )
        }
    }

    // MARK: - Evidence completeness (`completeness`)

    static let completenessAxis = "Evidence"

    static func completeness(_ token: String) -> GlomerisTerm {
        switch token {
        case "complete":
            return term(
                token, completenessAxis, "Fully measured",
                "Every check Glomeris wanted to run finished.",
                "circle.fill", .positive
            )
        case "partial":
            return term(
                token, completenessAxis, "Partly measured",
                "Some checks finished and some did not, so the picture is incomplete.",
                "circle.lefthalf.fill", .caution
            )
        case "failed":
            return term(
                token, completenessAxis, "Measurement failed",
                "The checks Glomeris needed could not be completed at all.",
                "xmark.circle.fill", .warning
            )
        default:
            return unrecognised(
                token, completenessAxis, "Unrecognised evidence state",
                "The CLI reported a completeness value this app has no wording for."
            )
        }
    }

    // MARK: - Evidence confidence (`confidence`)

    static let confidenceAxis = "Confidence"

    static func confidence(_ token: String) -> GlomerisTerm {
        switch token {
        case "high":
            return term(
                token, confidenceAxis, "High confidence",
                "The measurements agree and are recent.",
                "star.fill", .positive
            )
        case "medium":
            return term(
                token, confidenceAxis, "Medium confidence",
                "Good enough to act on with confirmation, not good enough to assume.",
                "star.lefthalf.fill", .caution
            )
        case "low":
            return term(
                token, confidenceAxis, "Low confidence",
                "Thin or old evidence. Verify before relying on this.",
                "star", .warning
            )
        default:
            return unrecognised(
                token, confidenceAxis, "Unrecognised confidence value",
                "The CLI reported a confidence value this app has no wording for."
            )
        }
    }

    // MARK: - Regenerability (`regenerability`)

    static let regenerabilityAxis = "Recreatable"

    static func regenerability(_ token: String) -> GlomerisTerm {
        switch token {
        case "regenerable_by_tool":
            return term(
                token, regenerabilityAxis, "A tool can recreate it",
                "Cleaning this costs a download or a cache warm-up, nothing more.",
                "arrow.triangle.2.circlepath", .positive
            )
        case "regenerable_by_rebuild":
            return term(
                token, regenerabilityAxis, "A rebuild can recreate it",
                "Cleaning this costs you a full rebuild the next time you need it.",
                "hammer.fill", .caution
            )
        case "not_regenerable":
            return term(
                token, regenerabilityAxis, "Cannot be recreated",
                "Nothing can bring this back. It is never a cleanup candidate.",
                "lock.fill", .guarded
            )
        case "unknown":
            return term(
                token, regenerabilityAxis, "Unknown",
                "Glomeris cannot tell whether this could be recreated.",
                "questionmark.circle.fill", .unknown
            )
        default:
            return unrecognised(
                token, regenerabilityAxis, "Unrecognised recreatability value",
                "The CLI reported a regenerability value this app has no wording for."
            )
        }
    }

    // MARK: - Storage impact (a measured size, not a token)

    static let impactAxis = "Storage impact"

    /// Wording for a reclaimable-size estimate.
    ///
    /// The tone is `.neutral` for EVERY size, on purpose. Size is an
    /// opportunity axis, not a safety axis: a 40 GB AUTO_SAFE target
    /// directory is the best thing on the list, and a 2 MB PROTECTED
    /// credential store is still untouchable. Tinting a number red because
    /// it is large, or green because it is small, would quietly teach the
    /// opposite. `GlomerisVocabularyTests` asserts this across a wide
    /// range of sizes so no later change can reintroduce it.
    ///
    /// `isLowerBound` renders as a leading `≥` because a partially
    /// measured resource's size is a floor, not a figure — the same
    /// convention `CandidateRowViewModel` already used.
    static func storageImpact(human: String?, isLowerBound: Bool) -> GlomerisTerm {
        guard let human, !human.isEmpty else {
            return GlomerisTerm(
                token: "",
                axis: impactAxis,
                title: "Size unknown",
                explanation: "Glomeris could not measure how much space this would free.",
                symbolName: "internaldrive.fill",
                tone: .neutral
            )
        }
        let title = isLowerBound ? "\u{2265} \(human)" : human
        let explanation = isLowerBound
            ? "At least this much would be freed. Some of it could not be measured, "
                + "so the real figure is higher."
            : "This much would be freed."
        return GlomerisTerm(
            token: human,
            axis: impactAxis,
            title: title,
            explanation: explanation,
            symbolName: "internaldrive.fill",
            tone: .neutral
        )
    }

    // MARK: - Storage impact tier (`impact_tier`, HORO-1307)

    static let impactTierAxis = "Worth a look"

    /// Wording for the `impact_tier` token Rust computed for a candidate
    /// (see `reporting::impact`), or `nil` when there is nothing to call
    /// out.
    ///
    /// # Why this returns an Optional
    ///
    /// `"normal"` and `"unknown"` return `nil`, and so does a missing token
    /// from an older CLI. A chip on every single row is not emphasis, it is
    /// noise — the whole value of the tier is that only the few rows worth
    /// pausing on carry it. `"unknown"` in particular has nothing to add,
    /// because the size badge beside it already reads "Size unknown", and a
    /// second chip repeating that would spend the user's attention saying
    /// the same thing twice.
    ///
    /// An unrecognised token does NOT return `nil`: a newer CLI inventing a
    /// tier this app has no wording for should surface visibly rather than
    /// vanish, the same rule every other vocabulary here follows.
    ///
    /// # Why every tier is `.neutral`
    ///
    /// Exactly the same reason `storageImpact` is, and it matters more here
    /// because a tier is closer to looking like a verdict. "Large" is not a
    /// warning. A large AUTO_SAFE candidate is the best news the list can
    /// carry, and a normal-sized PROTECTED one is still untouchable, so
    /// hue must stay reserved for the safety axis or the two become
    /// confusable at a glance. Emphasis is carried instead by a filled
    /// badge, a distinct symbol and the word itself — which is also what
    /// keeps the distinction alive in greyscale, under a colour-vision
    /// deficiency, and for anyone reading it via VoiceOver.
    /// `GlomerisVocabularyTests` asserts no tier is ever tinted.
    static func impactTier(_ token: String?) -> GlomerisTerm? {
        switch token {
        case "large":
            return term(
                "large", impactTierAxis, "Biggest wins",
                "One of the largest things Glomeris found. Reclaiming this would "
                    + "make a real difference to your free space.",
                "arrow.up.circle.fill", .neutral
            )
        case "notable":
            return term(
                "notable", impactTierAxis, "Worth a look",
                "Big enough to be worth your attention, though not the largest thing here.",
                "arrow.up.circle", .neutral
            )
        case "normal", "unknown", nil:
            // Nothing to add. See the doc comment above.
            return nil
        case let other?:
            return unrecognised(
                other, impactTierAxis, "Unrecognised size tier",
                "The CLI reported a storage-impact tier this app has no wording for."
            )
        }
    }

    // MARK: - Background monitor (`daemon status --json`)

    static let monitorAxis = "Background monitor"

    /// Whether the launch agent is loaded. A plain boolean from the CLI,
    /// reworded — "Loaded: Yes" told the user what a plist thinks, not what
    /// the product is doing.
    static func monitorLoaded(_ loaded: Bool) -> GlomerisTerm {
        loaded
            ? GlomerisTerm(
                token: "true",
                axis: monitorAxis,
                title: "Running",
                explanation: "Glomeris is watching disk space in the background.",
                symbolName: "bolt.horizontal.circle.fill",
                tone: .positive
            )
            : GlomerisTerm(
                token: "false",
                axis: monitorAxis,
                title: "Not running",
                explanation: "Nothing is watching disk space, so you will not be warned before it runs low.",
                symbolName: "bolt.horizontal.circle",
                tone: .caution
            )
    }

    /// The last heartbeat, as an already-formatted age ("8s", "2h").
    ///
    /// Deliberately tone-neutral when a heartbeat exists, even a very old
    /// one. Deciding that some age counts as "stale" would be a freshness
    /// threshold, and thresholds are the CLI's to set — inventing one here
    /// is exactly the kind of judgment the standing rule in
    /// GlomerisMenuBarApp.swift keeps out of Swift. The age is stated
    /// plainly and the user can see for themselves.
    ///
    /// Absence is different from staleness and is not a threshold, so
    /// "never checked in" reads as unknown rather than neutral.
    static func monitorHeartbeat(ageDescription: String?) -> GlomerisTerm {
        guard let ageDescription, !ageDescription.isEmpty else {
            return GlomerisTerm(
                token: "",
                axis: monitorAxis,
                title: "No check-in yet",
                explanation: "The background monitor has never reported in.",
                symbolName: "heart.slash",
                tone: .unknown
            )
        }
        return GlomerisTerm(
            token: ageDescription,
            axis: monitorAxis,
            title: "\(ageDescription) ago",
            explanation: "The background monitor last reported in \(ageDescription) ago.",
            symbolName: "heart.fill",
            tone: .neutral
        )
    }

    // MARK: - Action outcome (`outcome`, shared by execute and the audit log)

    static let outcomeAxis = "Outcome"

    static func outcome(_ token: String) -> GlomerisTerm {
        switch token {
        case "succeeded":
            return term(
                token, outcomeAxis, "Cleaned",
                "The action ran and the space was reclaimed.",
                "checkmark.circle.fill", .positive
            )
        case "failed":
            return term(
                token, outcomeAxis, "Failed",
                "The action started and could not finish.",
                "xmark.circle.fill", .critical
            )
        case "aborted_by_revalidation":
            return term(
                token, outcomeAxis, "Stopped safely",
                "The resource changed between checking and acting, so Glomeris "
                    + "stopped before altering anything.",
                "exclamationmark.triangle.fill", .caution
            )
        // HORO-1920. The background cleanup writes the intent before it acts and the
        // result after. A row that is still "Started" with nothing after it means the
        // result was never recorded, which is different from "Failed".
        case "attempted":
            return term(
                token, outcomeAxis, "Started",
                "Glomeris recorded that it was about to act. If no result follows, "
                    + "the result was not recorded.",
                "hourglass", .caution
            )
        case "interrupted":
            return term(
                token, outcomeAxis, "Interrupted",
                "The action started but did not finish. Glomeris re-checks the "
                    + "resource before trying again.",
                "pause.circle.fill", .caution
            )
        case "dry_run":
            return term(
                token, outcomeAxis, "Dry run only",
                "Nothing was changed. This was a rehearsal.",
                "info.circle.fill", .neutral
            )
        default:
            return unrecognised(
                token, outcomeAxis, "Unrecognised outcome",
                "The CLI reported an outcome this app has no wording for."
            )
        }
    }

    // MARK: - Refusal reason (`ExecuteRefusalReport.reason`)

    static let refusalAxis = "Not run"

    static func refusal(_ token: String) -> GlomerisTerm {
        switch token {
        case "resource_not_found":
            return term(
                token, refusalAxis, "No longer there",
                "Nothing on disk matches this resource any more.",
                "magnifyingglass", .warning
            )
        case "action_not_found":
            return term(
                token, refusalAxis, "No action available",
                "Glomeris has no registered way to clean this kind of resource.",
                "questionmark.circle.fill", .warning
            )
        case "action_mismatch":
            return term(
                token, refusalAxis, "Action did not match",
                "The requested action is not the one this resource resolves to, "
                    + "and Glomeris will not substitute a different one.",
                "exclamationmark.triangle.fill", .warning
            )
        case "protected":
            return term(
                token, refusalAxis, "Protected",
                "This resource is protected, so the action was refused.",
                "lock.shield.fill", .guarded
            )
        case "ask_no_consent":
            return term(
                token, refusalAxis, "Needed your confirmation",
                "This resource always asks first, and no confirmation was given.",
                "hand.raised.fill", .guarded
            )
        // HORO-1326. The CLI emits this one reason for two causes, and says so
        // itself: "(stale, or observed for a different resource)". The wording
        // here named only the first — "The resource changed after you
        // confirmed" — which under the second cause told the user something
        // untrue about their own filesystem. Both the title and the detail
        // avoid "no longer", because that asserts the confirmation was once
        // valid for this resource, and in the second cause it never was.
        case "ask_consent_mismatch":
            return term(
                token, refusalAxis, "Confirmation did not match",
                "The confirmation does not match this resource as Glomeris "
                    + "just observed it, so it was refused rather than reused.",
                "hand.raised.slash.fill", .guarded
            )
        case "auto_safe_contract_violation":
            return term(
                token, refusalAxis, "Safety contract violated",
                "The action would have done more than its automatic-safety "
                    + "contract allows, so it was refused.",
                "exclamationmark.octagon.fill", .critical
            )
        case "busy":
            return term(
                token, refusalAxis, "Another run is in progress",
                "Glomeris runs one action at a time. Try again once the other finishes.",
                "clock.fill", .neutral
            )
        default:
            return unrecognised(
                token, refusalAxis, "Refused",
                "The CLI refused for a reason this app has no wording for."
            )
        }
    }

    // MARK: - Who triggered an audited action (`AuditRecord.source`)

    static let sourceAxis = "Triggered by"

    static func actionSource(_ token: String) -> GlomerisTerm {
        switch token {
        case "execute":
            return term(
                token, sourceAxis, "You",
                "Run directly, from this app or from `glomeris execute`.",
                "person.fill", .neutral
            )
        case "free":
            return term(
                token, sourceAxis, "Automatic recovery",
                "Run by the background recovery loop as free space fell.",
                "arrow.triangle.2.circlepath", .neutral
            )
        case "emergency":
            return term(
                token, sourceAxis, "Emergency recovery",
                "Run by the emergency path, after ordinary recovery was not enough.",
                "exclamationmark.octagon.fill", .warning
            )
        // HORO-1310. Two tokens rather than one, because the interesting
        // question about an unattended deletion is which authority it ran
        // under: policy's own AUTO_SAFE verdict, or a standing consent you
        // granted in advance for a resource policy wanted asked about.
        // Collapsing them to "Autopilot" would lose the only part a reader
        // auditing the log afterwards actually needs.
        case "autopilot_auto_safe":
            return term(
                token, sourceAxis, "Autopilot",
                """
                Run without you present, inside the limits `glomeris autopilot` \
                grants. Policy classified this resource AUTO_SAFE on its own.
                """,
                "wand.and.stars", .neutral
            )
        case "autopilot_preauthorized_ask":
            return term(
                token, sourceAxis, "Autopilot, pre-authorised",
                """
                Run without you present, on a resource policy would have asked \
                about — you pre-authorised this kind and reason in advance.
                """,
                "checkmark.shield.fill", .warning
            )
        // HORO-1920. The background monitor's managed-resource sweep deletes
        // without Autopilot's `run` path, so it needs its own word: a reader
        // auditing the log must be able to tell it from a person's request.
        case "managed_sweep":
            return term(
                token, sourceAxis, "Background cleanup",
                """
                Run by the background monitor on a Glomeris-created generated \
                artifact, under the Autopilot grant and the managed-resource policy.
                """,
                "externaldrive.badge.minus", .neutral
            )
        default:
            return unrecognised(
                token, sourceAxis, "Unrecognised trigger",
                "The audit log recorded a trigger this app has no wording for."
            )
        }
    }

    // MARK: - Resource kind (`kind`)

    static let kindAxis = "Kind"

    /// Rendered as prose rather than as a chip, so `symbolName` is `nil`:
    /// the kind is what the row's primary line already says, and giving it
    /// its own coloured badge would compete with the three axes that
    /// actually need to be scanned.
    static func kind(_ token: String) -> GlomerisTerm {
        switch token {
        case "managed_cargo_library":
            return prose(token, kindAxis, "Managed Cargo library",
                         "Core-produced standalone library; native Cargo targets are excluded.")
        case "managed_generated":
            return prose(token, kindAxis, "Managed generated output",
                         "Core-produced artifacts guarded by ownership and retention policy.")
        case "xcode_derived_data":
            return prose(token, kindAxis, "Xcode derived data",
                         "Xcode's per-project build intermediates and indexes.")
        case "homebrew_cache":
            return prose(token, kindAxis, "Homebrew download cache",
                         "Bottles and source archives Homebrew has already installed from.")
        case "cargo_target_dir":
            return prose(token, kindAxis, "Rust build output",
                         "A Cargo `target/` directory: compiled artifacts for one project.")
        case "cargo_registry_cache":
            return prose(token, kindAxis, "Cargo registry cache",
                         "Crate sources and archives Cargo can download again.")
        case "node_modules":
            return prose(token, kindAxis, "node_modules",
                         "Installed JavaScript dependencies for one project.")
        case "node_package_manager_cache":
            return prose(token, kindAxis, "JavaScript package cache",
                         "npm, pnpm or Yarn's shared download cache.")
        case "docker_build_cache":
            return prose(token, kindAxis, "Docker build cache",
                         "Intermediate build layers Docker keeps to speed up rebuilds.")
        case "docker_image":
            return prose(token, kindAxis, "Docker image",
                         "An image held by the Docker daemon. Usually pulled from a "
                             + "registry, sometimes built here and held nowhere else. "
                             + "Glomeris cannot tell which, so it always asks.")
        case "docker_container":
            return prose(token, kindAxis, "Docker container",
                         "A container and its writable layer. Running it produced that "
                             + "layer; recreating the container does not bring it back.")
        case "docker_volume":
            return prose(token, kindAxis, "Docker volume",
                         "Storage a container writes into — often a local database. "
                             + "Glomeris never proposes removing one.")
        case "pip_cache":
            return prose(token, kindAxis, "pip cache",
                         "Wheels and downloads pip can fetch again.")
        case "uv_cache":
            return prose(token, kindAxis, "uv cache",
                         "Python packages uv has already downloaded.")
        case "go_build_cache":
            return prose(token, kindAxis, "Go build cache",
                         "Compiled Go objects, rebuilt on the next `go build`.")
        case "go_module_cache":
            return prose(token, kindAxis, "Go module cache",
                         "Go dependencies that can be downloaded again.")
        case "gradle_cache":
            return prose(token, kindAxis, "Gradle cache",
                         "Gradle's downloaded dependencies and build caches. Not your "
                             + "Gradle settings, which live beside it and are never touched.")
        case "maven_local_repository":
            return prose(token, kindAxis, "Maven local repository",
                         "Where Maven keeps dependencies — and where `mvn install` puts "
                             + "artifacts you built yourself, which may exist nowhere else. "
                             + "Glomeris cannot tell the two apart, so it always asks.")
        case "swiftpm_cache":
            return prose(token, kindAxis, "Swift package cache",
                         "Swift packages fetched by `swift build`.")
        case "swiftpm_build_dir":
            return prose(token, kindAxis, "Swift build output",
                         "A `.build` directory: compiled artifacts for one Swift package.")
        case "unknown":
            return prose(token, kindAxis, "Unrecognised kind",
                         "Glomeris does not recognise this resource, so it is protected.")
        default:
            return unrecognised(
                token, kindAxis, "Unrecognised kind",
                "The CLI reported a resource kind this app has no wording for."
            )
        }
    }

    // MARK: - Policy reason codes (`reasons`)

    static let reasonAxis = "Reason"

    /// The 25 `ReasonCode` values, as prose. These are the "why" behind a
    /// safety class and read best as a short list of sentences, so they
    /// carry no symbol and no tone of their own — the safety badge above
    /// them already carries the tone, and repeating it per reason would
    /// turn a PROTECTED resource's explanation into a wall of red.
    static func reason(_ token: String) -> GlomerisTerm {
        switch token {
        case "protected_credential_material":
            return prose(token, reasonAxis, "Holds credentials",
                         "This location stores keys, tokens or other secrets.")
        case "protected_git_internals":
            return prose(token, reasonAxis, "Git internals",
                         "Deleting this would damage a repository's history.")
        case "protected_infra_state":
            return prose(token, reasonAxis, "Infrastructure state",
                         "State files like Terraform's that cannot be regenerated safely.")
        case "protected_persistent_volume":
            return prose(token, reasonAxis, "Persistent volume data",
                         "Data a container was given to keep, not to cache.")
        case "protected_user_documents":
            return prose(token, reasonAxis, "Your documents",
                         "This is your own content, not a tool's cache.")
        case "protected_system_path":
            return prose(token, reasonAxis, "System path",
                         "Owned by macOS. Glomeris never touches it.")
        case "protected_unsafe_mount_or_symlink":
            return prose(token, reasonAxis, "Unsafe mount or link",
                         "The path crosses a mount point or symlink, so deleting it "
                             + "could reach somewhere unintended.")
        case "protected_unknown_resource_kind":
            return prose(token, reasonAxis, "Unrecognised kind",
                         "Glomeris does not recognise this, and refuses by default "
                             + "rather than guessing.")
        case "evidence_incomplete":
            return prose(token, reasonAxis, "Evidence incomplete",
                         "Some checks did not finish, so the picture has gaps.")
        case "evidence_stale":
            return prose(token, reasonAxis, "Evidence out of date",
                         "The measurements are too old to act on.")
        case "evidence_probe_failed":
            return prose(token, reasonAxis, "A check failed",
                         "A measurement Glomeris needed could not be taken.")
        case "resource_in_active_use":
            return prose(token, reasonAxis, "In active use",
                         "Something is using this right now.")
        case "git_worktree_dirty":
            // HORO-1828: this generic default is deliberately imprecise —
            // `classify` fires this reason on `dirty || worktree`
            // (`src/policy/engine.rs`), and a linked worktree with
            // NOTHING dirty previously read as "has uncommitted work",
            // which is false. A caller holding the real `ExplainReport`'s
            // `git` block must call `gitWorktreeDirtyWording(git:)`
            // instead of this generic fallback — see
            // `CandidateDetailViewModel.reasonTerms`, the one caller that
            // matters, which does exactly that.
            return prose(token, reasonAxis, "Working tree not settled",
                         "Either the repository has uncommitted work, or this is a "
                             + "linked worktree — see the Git details below for which.")
        case "rebuild_cost_high":
            return prose(token, reasonAxis, "Expensive to rebuild",
                         "Recreating this would cost you real time.")
        case "regenerability_unknown":
            return prose(token, reasonAxis, "Not known to be reproducible",
                         "Glomeris could not establish that this can be downloaded "
                             + "or built again, so it will not clean it on its own.")
        case "recoverability_irreversible":
            return prose(token, reasonAxis, "Cannot be recreated",
                         "Nothing can bring this back once it is gone.")
        case "owning_tool_live":
            return prose(token, reasonAxis, "Owning tool is running",
                         "The tool that manages this is currently running.")
        case "docker_object_in_use":
            return prose(token, reasonAxis, "Docker is using this",
                         "Docker reported this as in use — a running container, or "
                             + "something a running container depends on.")
        case "docker_activity_unknown":
            return prose(token, reasonAxis, "Docker did not say if it's in use",
                         "Docker could not be asked, or did not answer. Unanswered is "
                             + "not the same as unused.")
        case "evidence_fresh_and_complete":
            return prose(token, reasonAxis, "Evidence fresh and complete",
                         "Every check finished, recently.")
        case "regenerable_by_tool":
            return prose(token, reasonAxis, "A tool can recreate it",
                         "Nothing is lost permanently by cleaning it.")
        case "no_active_use_observed":
            return prose(token, reasonAxis, "No active use seen",
                         "Nothing was observed using this.")
        case "protected_executable_dependency":
            return prose(token, reasonAxis, "A hook or daemon depends on this",
                         "A configured hook, daemon or LaunchAgent is set up to run a "
                             + "file inside here. Removing it would break that.")
        case "executable_running_from_resource":
            return prose(token, reasonAxis, "Something is running from here",
                         "A running process's program file is inside here right now.")
        case "executable_dependency_unknown":
            // HORO-1868: narrowed. This now fires ONLY when a hook config
            // (or the check for programs running from here) itself could
            // not be read at all — never for a reference that WAS read
            // but whose target couldn't be confirmed, which is now
            // `protected_unresolved_executable_dependency` below.
            return prose(token, reasonAxis, "Could not check for a dependency",
                         "A hook config, or the check for programs running from here, "
                             + "could not be read, so Glomeris will not assume it is safe.")
        case "protected_unresolved_executable_dependency":
            return prose(token, reasonAxis, "Hook target could not be confirmed",
                         "A configured hook, daemon or LaunchAgent command could not be "
                             + "traced to a definite file, so it may run something inside "
                             + "here. This cannot be overridden. Pointing that command at "
                             + "an absolute file path lets Glomeris check it again.")
        case "shared_build_cache_blast_radius":
            return prose(token, reasonAxis, "Shared by other projects",
                         "Cargo's own configuration resolves this build cache outside "
                             + "this project, so an unknown number of other projects may "
                             + "share it. Cleaning it would force a cold rebuild for all "
                             + "of them.")
        case "target_ownership_unknown":
            return prose(token, reasonAxis, "Could not confirm ownership",
                         "Cargo's own configuration could not be read, so Glomeris could "
                             + "not confirm whether this build cache is local or shared.")
        case "protected_keep_marker":
            return prose(token, reasonAxis, "Marked to keep",
                         "A keep marker (.ca-keep) was found here, so Glomeris will not "
                             + "clean it. This cannot be overridden.")
        case "owner_receipt_present":
            return prose(token, reasonAxis, "Another session claims this",
                         "An owner receipt was found here. Glomeris cannot tell whether "
                             + "that session is finished, so it will only clean this if "
                             + "you say so.")
        case "protective_marker_unverified":
            return prose(token, reasonAxis, "Could not check for a keep marker",
                         "Glomeris could not finish looking for a keep marker or owner "
                             + "receipt here, so it will not assume there is none.")
        default:
            return unrecognised(
                token, reasonAxis, "Unrecognised reason",
                "The CLI gave a reason this app has no wording for."
            )
        }
    }

    // MARK: - AI provider connection test (`llm-check` -> `outcome`, HORO-1309)

    static let llmCheckAxis = "AI provider"

    /// Wording for the `outcome` token `glomeris llm-check --json` reports
    /// (see `actions::llm::llm_check_outcome`, its sole producer, which
    /// `scripts/check-vocabulary-covers-cli-tokens.sh` diffs against this
    /// table).
    ///
    /// # Why these five states stay apart
    ///
    /// This is HORO-1299's lesson in vocabulary form. A BYOK setup can fail
    /// in ways that need completely different things from the user, and
    /// collapsing them into one "connection failed" is what made that
    /// failure undiagnosable: "nothing was sent, fix these fields" is a
    /// local problem, "nothing answered" is a network or address problem,
    /// and "the provider answered and refused" is a credential, path or
    /// model-entitlement problem. Each explanation names what to go and
    /// look at, because a diagnostic that does not is just a red dot.
    ///
    /// # Why tone is used here when the candidate axes refuse it
    ///
    /// Tint is reserved for the safety axis *in a candidate row*, so a large
    /// AUTO_SAFE opportunity can never be misread as a hazard. Nothing here
    /// ever renders in a candidate row: this is the result of one diagnostic
    /// the user explicitly asked for, where "did it work" is the entire
    /// content, so a tone states the answer rather than implying a verdict
    /// about a file. The symbol and the words still carry it alone in
    /// greyscale and under VoiceOver, which `GlomerisVocabularyTests`
    /// asserts for this axis along with every other.
    ///
    /// Nothing in this table names a provider, a host or a model: AC 6 keeps
    /// the configuration generic, and wording that guessed at "your OpenAI
    /// key" would be wrong for every self-hosted and gateway setup.
    static func llmCheckOutcome(_ token: String) -> GlomerisTerm {
        switch token {
        case "ok":
            return term(
                "ok", llmCheckAxis, "Connected",
                "Your provider answered. The address, key and model all work.",
                "checkmark.seal.fill", .positive
            )
        case "misconfigured":
            return term(
                "misconfigured", llmCheckAxis, "Not set up yet",
                "Nothing was sent, because these settings cannot work as they stand. "
                    + "Fill in the missing field, or fix the one the message names.",
                "gearshape.fill", .caution
            )
        case "unreachable":
            return term(
                "unreachable", llmCheckAxis, "No answer",
                "Nothing answered at that address. Check the address itself, and whether "
                    + "the service is running and reachable from this machine.",
                "wifi.slash", .warning
            )
        case "rejected":
            return term(
                "rejected", llmCheckAxis, "Provider refused",
                "The provider answered and turned the request down — usually a key it "
                    + "does not accept, a path it does not serve, or a model this account "
                    + "cannot use.",
                "hand.raised.fill", .warning
            )
        case "unusable_response":
            return term(
                "unusable_response", llmCheckAxis, "Unexpected reply",
                "Something answered, but not with anything Glomeris could read as a "
                    + "completion. The address is probably not the API root.",
                "exclamationmark.bubble.fill", .caution
            )
        default:
            return unrecognised(
                token, llmCheckAxis, "Unrecognised result",
                "The CLI reported a connection-test result this app has no wording for."
            )
        }
    }

    // MARK: - Why a recovery run stopped (HORO-1506)

    static let stopReasonAxis = "Why it stopped"

    /// `StopReason` as the CLI tags it (`src/reporting/dto.rs` —
    /// `stop_reason_tag`, diffed by this project's vocabulary guard).
    ///
    /// # Why every one of these is a sentence about the goal
    ///
    /// A recovery run either reached the goal or did not, and the product
    /// rule is that a run which did not must say so rather than collapsing
    /// into "Done". Six of these seven stops leave the disk short of what the
    /// user asked for, and each leaves them a different next step: wait for
    /// the tools to release what they are holding, raise a limit, widen what
    /// Autopilot may do or start the run yourself, look at what needs
    /// confirming, start it again, or read an error. A single "Finished" would
    /// be true of all six and useful for none.
    ///
    /// `stopped_by_user` is the one stop that is nobody's problem: the run did
    /// what it was told twice over — it ran, and then it stopped. It is toned
    /// `neutral` rather than `caution` for that reason, and it still says the
    /// goal was not reached.
    ///
    /// `safe_exhausted` is the one with teeth. It means nothing safe remained
    /// *among the resources this run could see and was allowed to take* —
    /// which is not a finding that the disk holds nothing else, and must not
    /// be worded as one. Anything that needed confirmation, belonged to work
    /// in progress, or was protected is still there, and saying "nothing left
    /// to clean" would be false in the ordinary case rather than a rare one.
    ///
    /// `envelope_refused` is the one that exists so `safe_exhausted` stays
    /// true (HORO-1510). An Autopilot run that spends its action, byte or time
    /// budget, or meets a candidate of a kind it was not allowed, has refused
    /// everything it saw — which looks identical from the loop's side and means
    /// something completely different to the user. Worded as "nothing safe
    /// left" it would tell someone their disk is out of safe opportunities when
    /// a run they start themselves would find plenty, so it gets its own words
    /// and names whose limit it was.
    ///
    /// # Why tone is used here
    ///
    /// Same reasoning as the connection test above: nothing in this table
    /// ever renders in a candidate row, where tint is reserved for the safety
    /// axis. This is the result of one run the user started, where "did it
    /// get there" is the whole content. The symbol and the words carry it
    /// alone in greyscale and under VoiceOver.
    static func stopReason(_ token: String) -> GlomerisTerm {
        switch token {
        case "target_reached":
            return term(
                "target_reached", stopReasonAxis, "Goal reached",
                "Re-measured free space meets your recovery goal. The figure is read from "
                    + "the disk after the last action, not added up from estimates.",
                "checkmark.circle.fill", .positive
            )
        case "safe_exhausted":
            return term(
                "safe_exhausted", stopReasonAxis, "Nothing safe left to take",
                "The run stopped short of the goal because nothing remained that it could "
                    + "take on its own. What is left needs your confirmation, belongs to work "
                    + "in progress, or is protected — it has not gone anywhere.",
                "hand.raised.fill", .caution
            )
        case "budget_exceeded":
            return term(
                "budget_exceeded", stopReasonAxis, "Reached a limit you set",
                "The run stopped short of the goal because it hit one of its own limits on "
                    + "actions, bytes or time. Raise the limit, or run it again to continue "
                    + "from where the disk now stands.",
                "gauge.with.dots.needle.33percent", .caution
            )
        case "no_progress":
            return term(
                "no_progress", stopReasonAxis, "Stopped making headway",
                "An iteration freed nothing measurable, so the run stopped rather than "
                    + "repeat itself. What the detectors offered is no longer there, or "
                    + "something is putting it back as fast as it is removed.",
                "arrow.triangle.2.circlepath", .caution
            )
        case "envelope_refused":
            return term(
                "envelope_refused", stopReasonAxis, "Autopilot reached its authority",
                "The run stopped short of the goal because Autopilot came to the end of what "
                    + "you authorized it to do on its own. That is a limit on Autopilot, not a "
                    + "finding about this disk — a recovery you start yourself is bounded only "
                    + "by what you ask for.",
                "lock.shield.fill", .caution
            )
        case "stopped_by_user":
            return term(
                "stopped_by_user", stopReasonAxis, "You stopped it",
                "The run stopped because you asked it to. The action that was already "
                    + "running finished first — nothing was left half-done — and whatever it "
                    + "freed stays freed.",
                "stop.circle.fill", .neutral
            )
        case "error":
            return term(
                "error", stopReasonAxis, "Stopped by an error",
                "Something went wrong mid-run and it stopped there. Whatever had already "
                    + "been freed stays freed — the reported figure is the disk as it now "
                    + "stands.",
                "exclamationmark.triangle.fill", .warning
            )
        default:
            return unrecognised(
                token, stopReasonAxis, "Unrecognised stop",
                "The CLI reported a reason for stopping this app has no wording for. The "
                    + "measured before and after figures beside it are still what the disk says."
            )
        }
    }

    // MARK: - Which Autopilot limit refused (HORO-1510)

    static let autopilotRefusalAxis = "Autopilot authority"

    /// The gate's `RefusalReason` as the CLI tags it (`src/autopilot/gate.rs` —
    /// `as_str`, diffed by this project's vocabulary guard).
    ///
    /// # Why these are worded as facts about Autopilot, not about the disk
    ///
    /// Every one of these means the same thing to the loop — "not this
    /// candidate" — and something different to the user, and the difference is
    /// entirely about whose decision it was. Three of them (`protected_refused`,
    /// `unknown_incomplete_refused`, `reclaim_size_unknown`) are policy
    /// refusing on evidence, and a run the user starts refuses them again.
    /// The rest are the envelope: a kind not on the allowlist, a budget spent, a
    /// pressure floor not met, Autopilot switched off. Those are one click from
    /// being available, and wording them like the first three would tell a user
    /// something is off limits when it is not.
    ///
    /// Read from `RecoveryRunReportDto.envelopeRefusal`, and only when
    /// `stopReason == "envelope_refused"` — this is the *specific* limit behind
    /// that stop, so the two are shown together rather than one standing in for
    /// the other.
    ///
    /// # Why tone is used here
    ///
    /// Same reasoning as `stopReason`: this renders in the result of one run,
    /// never in a candidate row, where tint belongs to the safety axis. The
    /// words carry it alone in greyscale and under VoiceOver.
    static func autopilotRefusal(_ token: String) -> GlomerisTerm {
        switch token {
        case "autopilot_revoked":
            return term(
                "autopilot_revoked", autopilotRefusalAxis, "Autopilot is switched off",
                "Autopilot is not enabled, so it did nothing. Nothing was examined and "
                    + "nothing was removed. You can still start a recovery yourself.",
                "power", .neutral
            )
        case "kind_not_allowed":
            return term(
                "kind_not_allowed", autopilotRefusalAxis, "Not a kind you allowed",
                "This kind of storage is not on the list Autopilot may act on. It is still "
                    + "there, and a recovery you start yourself can take it.",
                "list.bullet.rectangle", .caution
            )
        case "protected_refused":
            return term(
                "protected_refused", autopilotRefusalAxis, "Protected by policy",
                "Policy refuses this on the evidence, not Autopilot — a recovery you start "
                    + "yourself refuses it too. Nothing you can authorize changes that.",
                "lock.fill", .warning
            )
        case "unknown_incomplete_refused":
            return term(
                "unknown_incomplete_refused", autopilotRefusalAxis, "Evidence is incomplete",
                "What is known about this resource is incomplete or out of date, so nothing "
                    + "acts on it unattended. This is policy refusing, not Autopilot.",
                "questionmark.folder.fill", .warning
            )
        case "ask_not_preauthorized":
            return term(
                "ask_not_preauthorized", autopilotRefusalAxis, "Needs your confirmation",
                "This one would ask before acting, and you have not pre-authorized that risk "
                    + "for Autopilot. It is waiting for you, not gone.",
                "hand.raised.fill", .caution
            )
        case "action_budget_exhausted":
            return term(
                "action_budget_exhausted", autopilotRefusalAxis, "Used up its action budget",
                "Autopilot performed every action you allowed it in one run. Whatever it "
                    + "freed stays freed; raise the limit or continue the recovery yourself.",
                "number.circle.fill", .caution
            )
        case "time_budget_exhausted":
            return term(
                "time_budget_exhausted", autopilotRefusalAxis, "Ran out of its time budget",
                "Autopilot reached the time you allowed it for one run and stopped between "
                    + "actions rather than mid-way through one.",
                "clock.fill", .caution
            )
        case "byte_budget_exhausted":
            return term(
                "byte_budget_exhausted", autopilotRefusalAxis, "Reached its size budget",
                "Taking this would pass the total amount you allowed Autopilot to reclaim in "
                    + "one run. Nothing is wrong with the candidate — the budget is spent.",
                "externaldrive.fill", .caution
            )
        case "reclaim_size_unknown":
            return term(
                "reclaim_size_unknown", autopilotRefusalAxis, "Size could not be measured",
                "How much this would reclaim could not be measured, so it cannot be charged "
                    + "against a size budget and is not taken unattended. Policy's rule, not "
                    + "the envelope's.",
                "ruler.fill", .warning
            )
        case "disk_pressure_too_low":
            return term(
                "disk_pressure_too_low", autopilotRefusalAxis, "Disk is not under enough pressure",
                "Autopilot is set to act only from a given pressure level upwards, and this "
                    + "disk is below it. Nothing was examined or removed.",
                "gauge.with.dots.needle.33percent", .neutral
            )
        default:
            return unrecognised(
                token, autopilotRefusalAxis, "Unrecognised Autopilot limit",
                "The CLI named a limit this app has no wording for. Autopilot stopped short "
                    + "of the goal, and nothing beyond what it reported was removed."
            )
        }
    }

    // MARK: - A refused recovery goal (HORO-1506)

    static let goalRejectionAxis = "Recovery goal"

    /// `GoalRejection` as the CLI tags it (`src/executor/goal.rs` — `as_str`,
    /// diffed by this project's vocabulary guard).
    ///
    /// These are the states where *nothing ran*, which is the fact each
    /// explanation leads with. A refusal that read like a result would be the
    /// worse failure of the two: a user shown "recovery finished, 0 bytes
    /// freed" learns nothing about the disk and something false about the
    /// tool.
    ///
    /// `not_an_improvement` is not an input error. It is the guard against a
    /// goal that a full disk already satisfies — asking a 94%-used volume to
    /// reach 95% used is a well-formed request to delete nothing, and the CLI
    /// refuses it rather than running an empty loop and reporting success.
    static func goalRejection(_ token: String) -> GlomerisTerm {
        switch token {
        case "not_finite":
            return term(
                "not_finite", goalRejectionAxis, "Not a usable number",
                "Nothing ran. The recovery goal has to be an ordinary percentage of the "
                    + "disk in use.",
                "questionmark.circle.fill", .caution
            )
        case "out_of_range":
            return term(
                "out_of_range", goalRejectionAxis, "Outside 0–100%",
                "Nothing ran. A recovery goal is a share of this disk, so it has to fall "
                    + "between 0% and 100% used.",
                "arrow.left.and.right.circle.fill", .caution
            )
        case "not_an_improvement":
            return term(
                "not_an_improvement", goalRejectionAxis, "Already met",
                "Nothing ran, because this goal asks for no more free space than the disk "
                    + "already has. Choose a goal below current usage to reclaim anything.",
                "equal.circle.fill", .caution
            )
        default:
            return unrecognised(
                token, goalRejectionAxis, "Goal refused",
                "The CLI refused this recovery goal for a reason this app has no wording "
                    + "for. Nothing ran."
            )
        }
    }

    // MARK: - A refused settings change (HORO-1507)

    static let settingsRejectionAxis = "Preferences"

    /// `SettingsRejection` as the CLI tags it (`src/settings/mod.rs` —
    /// `as_str`, diffed by this project's vocabulary guard).
    ///
    /// Every explanation names *which of the two numbers* was refused, and
    /// names it in words rather than by flag. "Out of range" is useless advice
    /// on a pane showing two percentages; "the alert threshold has to be
    /// between 1% and 99% used" tells the user which control to move.
    ///
    /// `goal_not_below_notify_threshold` is the one refusal that is about
    /// neither number on its own, and its wording says so: it names both, and
    /// says moving either one fixes it. A user told only "invalid goal" would
    /// try harder at the goal, which is the field they may not want to change.
    static func settingsRejection(_ token: String) -> GlomerisTerm {
        switch token {
        case "notify_threshold_not_finite":
            return term(
                "notify_threshold_not_finite", settingsRejectionAxis, "Not a usable number",
                "Nothing was saved. The alert threshold has to be an ordinary percentage of "
                    + "the disk in use.",
                "questionmark.circle.fill", .caution
            )
        case "notify_threshold_out_of_range":
            return term(
                "notify_threshold_out_of_range", settingsRejectionAxis, "Threshold out of range",
                "Nothing was saved. The alert threshold has to be between 1% and 99% used — "
                    + "0% would never stop alerting and 100% would never start.",
                "arrow.left.and.right.circle.fill", .caution
            )
        case "goal_not_finite":
            return term(
                "goal_not_finite", settingsRejectionAxis, "Not a usable number",
                "Nothing was saved. The recovery goal has to be an ordinary percentage of "
                    + "the disk in use.",
                "questionmark.circle.fill", .caution
            )
        case "goal_out_of_range":
            return term(
                "goal_out_of_range", settingsRejectionAxis, "Goal outside 0–100%",
                "Nothing was saved. A recovery goal is a share of this disk, so it has to "
                    + "fall between 0% and 100% used.",
                "arrow.left.and.right.circle.fill", .caution
            )
        case "goal_not_below_notify_threshold":
            return term(
                "goal_not_below_notify_threshold", settingsRejectionAxis,
                "Goal is not below the threshold",
                "Nothing was saved. Recovery would aim at a disk no emptier than the one "
                    + "that raised the alert. Lower the recovery goal, or raise the alert "
                    + "threshold above it.",
                "arrow.down.right.and.arrow.up.left.circle.fill", .caution
            )
        case "goal_refused":
            return term(
                "goal_refused", settingsRejectionAxis, "Goal refused",
                "Nothing was saved. The CLI would not accept this recovery goal. Its own "
                    + "explanation is shown below.",
                "exclamationmark.circle.fill", .caution
            )
        default:
            return unrecognised(
                token, settingsRejectionAxis, "Change refused",
                "The CLI refused this change for a reason this app has no wording for. "
                    + "Nothing was saved."
            )
        }
    }

    // MARK: - Answers to a pressure alert (HORO-1508)

    static let episodeResponseAxis = "Pressure alert"

    /// `EpisodeResponse` as the CLI tags it (`src/monitor/episode.rs` —
    /// `EpisodeResponse::as_str`, diffed by this project's vocabulary guard).
    ///
    /// These three are not only display wording: they are the *buttons* on a
    /// macOS notification, and the set is read from
    /// `PressureStatusReport.responses` rather than known here, so the app
    /// cannot offer a fourth action the CLI would refuse after the user pressed
    /// it.
    ///
    /// Every title says what the button does, and none of them is "Skip".
    /// HORO-1508 requires that, and the reason is the difference between the
    /// last two: one of them silences this episode and one of them silences it
    /// *for a while*. "Skip" would be an equally good name for either, so a
    /// user choosing it could not know which they had chosen.
    ///
    /// # Nothing here deletes anything
    ///
    /// Note what the first title does *not* say. "Review & recover" opens the
    /// Recovery screen at the user's goal; it does not start a recovery. A
    /// notification button that began deleting files on one press would be the
    /// campaign's rule about crossing a threshold broken at the one place a user
    /// is least able to read carefully, and the wording has to survive being
    /// skimmed.
    static func episodeResponse(_ token: String) -> GlomerisTerm {
        switch token {
        case "review_and_recover":
            return term(
                "review_and_recover", episodeResponseAxis, "Review & recover",
                "Opens Recovery at your recovery goal, showing what could be reclaimed. "
                    + "Nothing is deleted until you start a run there.",
                "arrow.forward.circle.fill", .positive
            )
        case "remind_later":
            return term(
                "remind_later", episodeResponseAxis, "Remind me later",
                "Puts this alert aside and raises it again after the snooze, if the disk is "
                    + "still under pressure then. Monitoring carries on meanwhile.",
                "clock.arrow.circlepath", .caution
            )
        case "ignore_episode":
            return term(
                "ignore_episode", episodeResponseAxis, "Ignore this alert",
                "Says nothing more about this particular episode. If usage drops and climbs "
                    + "past your threshold again, that is a new episode and it will alert.",
                "bell.slash.fill", .neutral
            )
        default:
            return unrecognised(
                token, episodeResponseAxis, "Unrecognised answer",
                "The CLI reported an answer to a pressure alert this app has no wording for."
            )
        }
    }

    // MARK: - A refused answer to a pressure alert (HORO-1508)

    /// Deliberately not the same axis name as the answers above, even though
    /// both belong to one notification. These terms are about the *answer* —
    /// whether the one the user gave could be recorded — and a VoiceOver user
    /// hearing "Pressure alert: no longer under pressure" would reasonably take
    /// it for a reading of the disk rather than the fate of their button press.
    static let episodeRejectionAxis = "Pressure alert answer"

    /// `EpisodeRejection` as the CLI tags it (`src/monitor/episode.rs` —
    /// `EpisodeRejection::as_str`, diffed by this project's vocabulary guard).
    ///
    /// Both of these are races, not malfunctions, and the ordinary cause of both
    /// is the good news: the disk recovered between the banner appearing and the
    /// button being pressed. So neither is worded as an error, and both say what
    /// is true of the machine rather than what went wrong with the request —
    /// "there is no longer an alert to answer" is information; "invalid state"
    /// is not.
    ///
    /// Both are `.neutral` for that reason. A user who pressed a button and was
    /// shown a warning would reasonably conclude their choice had not been
    /// taken, and would go looking for a way to make it stick — for a condition
    /// that had already resolved itself.
    static func episodeRejection(_ token: String) -> GlomerisTerm {
        switch token {
        case "no_open_episode":
            return term(
                "no_open_episode", episodeRejectionAxis, "No longer under pressure",
                "Nothing was recorded, because disk usage has already fallen back below your "
                    + "alert threshold. There is no alert left to answer.",
                "checkmark.circle.fill", .neutral
            )
        case "no_notification_due":
            return term(
                "no_notification_due", episodeRejectionAxis, "Nothing was owed",
                "Nothing was recorded, because no alert was waiting to be shown — it had "
                    + "already been shown, or the episode had ended.",
                "bell.badge.slash.fill", .neutral
            )
        default:
            return unrecognised(
                token, episodeRejectionAxis, "Answer not recorded",
                "The CLI would not record this answer, for a reason this app has no wording "
                    + "for. Disk monitoring is unaffected."
            )
        }
    }

    // MARK: - Developer-workspace state (HORO-1511)

    /// The five worktree vocabularies below describe where a developer's work
    /// stands, not what Glomeris may do about it — and they are deliberately
    /// `prose`, with no symbol and no tone of their own, for that reason.
    ///
    /// "Already merged" is the single most persuasive thing this repository can
    /// compute about a directory (`src/workspace/mod.rs` says so, and keeps
    /// those facts out of `Evidence` on the strength of it). Rendered as a green
    /// chip it would read as clearance, next to a resource whose own policy
    /// class may well be PROTECTED. A sentence in the secondary line cannot do
    /// that: the safety and actionability axes stay the only coloured things on
    /// the surface, exactly as they are in the candidates list.
    ///
    /// Every fallback reads as "not known" rather than as the reassuring end of
    /// its scale, which matters more here than in most tables. Each of these
    /// vocabularies has a real `unknown` token standing for "a probe could not
    /// answer", and Rust counts every one of them as *possible* outstanding work
    /// rather than as an absence of it (`ActivityState::may_be_in_use`,
    /// `UpstreamState::may_hold_unpushed_work`, `MergedState::Unknown`'s
    /// "deliberately not a guess"). Wording that drifts towards "idle" or
    /// "merged" would undo that on the way to the screen.
    ///
    /// The two HORO-1545 vocabularies are the strongest-sounding of the five and
    /// the ones most in need of that restraint. "The same work is already on the
    /// other branch" is very nearly a case for deleting a directory, and it is
    /// not one: it describes the commits that were compared and says nothing
    /// about the file a developer has open right now. Both vocabularies keep to
    /// what was compared, and neither says "safe", "finished" or "done".

    static let worktreeActivityAxis = "Worktree activity"

    /// `ActivityState` as the CLI tags it (`src/workspace/group.rs` —
    /// `ActivityState::tag`, diffed by this project's vocabulary guard).
    static func worktreeActivity(_ token: String) -> GlomerisTerm {
        switch token {
        case "in_use":
            return prose(
                token, worktreeActivityAxis, "In use now",
                "Something has a file open here, is working inside it, or the tool that owns "
                    + "it is running."
            )
        case "idle":
            return prose(
                token, worktreeActivityAxis, "Idle",
                "Every activity probe answered, and none of them found anything using this "
                    + "worktree."
            )
        case "unknown":
            return prose(
                token, worktreeActivityAxis, "Activity not known",
                "At least one activity probe could not answer, so this worktree is not known "
                    + "to be idle."
            )
        default:
            return unrecognised(
                token, worktreeActivityAxis, "Unrecognised activity state",
                "The CLI reported a worktree activity state this app has no wording for."
            )
        }
    }

    static let worktreeUpstreamAxis = "Published state"

    /// `UpstreamState` as the CLI tags it (`src/workspace/branch.rs` —
    /// `UpstreamState::tag`, diffed by this project's vocabulary guard).
    ///
    /// `untracked` is the one worth reading twice: it does not mean nothing is
    /// unpushed, it means there is nothing published to compare against, which
    /// is the more cautious of the two readings and not the more obvious one.
    static func worktreeUpstream(_ token: String) -> GlomerisTerm {
        switch token {
        case "untracked":
            return prose(
                token, worktreeUpstreamAxis, "No upstream branch",
                "Nothing published to compare against, so commits here may exist only on this "
                    + "Mac."
            )
        case "tracking":
            return prose(
                token, worktreeUpstreamAxis, "Tracks a remote branch",
                "Counted against its upstream, so how far ahead and behind it is is known."
            )
        case "unknown":
            return prose(
                token, worktreeUpstreamAxis, "Publish state not known",
                "The comparison against a remote could not be made, so unpushed work cannot "
                    + "be ruled out."
            )
        default:
            return unrecognised(
                token, worktreeUpstreamAxis, "Unrecognised publish state",
                "The CLI reported a branch publish state this app has no wording for."
            )
        }
    }

    static let worktreeMergedAxis = "Merge state"

    /// `MergedState` as the CLI tags it (`src/workspace/branch.rs` —
    /// `MergedState::tag`, diffed by this project's vocabulary guard).
    ///
    /// Neither of the two answers names the branch it is about: that is
    /// `merged_into`, and the surface renders it beside this wording, because
    /// "already merged" without saying what into is half a fact
    /// (`MergedState::compared_against`).
    static func worktreeMerged(_ token: String) -> GlomerisTerm {
        switch token {
        case "merged":
            return prose(
                token, worktreeMergedAxis, "Already merged",
                "Every commit on this branch is also on the branch it was compared against."
            )
        case "not_merged":
            return prose(
                token, worktreeMergedAxis, "Not merged",
                "This branch has at least one commit the branch it was compared against does "
                    + "not."
            )
        case "unknown":
            return prose(
                token, worktreeMergedAxis, "Merge state not known",
                "No default branch was recorded to compare against, and Glomeris does not "
                    + "guess at one."
            )
        default:
            return unrecognised(
                token, worktreeMergedAxis, "Unrecognised merge state",
                "The CLI reported a branch merge state this app has no wording for."
            )
        }
    }

    static let worktreeEquivalenceAxis = "Integration state"

    /// `PatchEquivalence` as the CLI tags it (`src/workspace/branch.rs` —
    /// `PatchEquivalence::tag`, diffed by this project's vocabulary guard).
    ///
    /// The answer to "has this work landed over there by some route other than
    /// a merge" — a squash, a rebase, a cherry-pick. Four tokens rather than a
    /// boolean, and `not_applicable` is the one worth reading twice: it means
    /// there was no question to ask because the branch is merged outright, and
    /// it is emphatically not a quiet way of saying no.
    static func worktreeEquivalence(_ token: String) -> GlomerisTerm {
        switch token {
        case "equivalent":
            return prose(
                token, worktreeEquivalenceAxis, "Same work already landed",
                "The commits here also exist on the branch they were compared against, under "
                    + "different commit ids. Nothing is said about anything changed since."
            )
        case "not_equivalent":
            return prose(
                token, worktreeEquivalenceAxis, "Work not found elsewhere",
                "The commits here were compared against that branch and no equivalent of them "
                    + "was found on it."
            )
        case "not_applicable":
            return prose(
                token, worktreeEquivalenceAxis, "Nothing to compare",
                "This branch is already merged outright, so there was no separate question to "
                    + "ask."
            )
        case "unknown":
            return prose(
                token, worktreeEquivalenceAxis, "Integration not known",
                "The comparison could not be made or was not attempted, so work landing "
                    + "elsewhere can neither be shown nor ruled out."
            )
        default:
            return unrecognised(
                token, worktreeEquivalenceAxis, "Unrecognised integration state",
                "The CLI reported a branch integration state this app has no wording for."
            )
        }
    }

    static let worktreeEquivalenceMethodAxis = "How that was established"

    /// `EquivalenceMethod` as the CLI tags it (`src/workspace/branch.rs` —
    /// `EquivalenceMethod::tag`, diffed by this project's vocabulary guard).
    ///
    /// Shown because the two are not equally strong, and a surface that showed
    /// only "same work already landed" would present the weaker one as the
    /// stronger. Per-commit means every commit was matched individually.
    /// Content means the files came out the same and nobody established how.
    static func worktreeEquivalenceMethod(_ token: String) -> GlomerisTerm {
        switch token {
        case "per_commit_patch_id":
            return prose(
                token, worktreeEquivalenceMethodAxis, "Matched commit by commit",
                "Each commit here was matched to an equivalent one on the other branch."
            )
        case "content_identical":
            return prose(
                token, worktreeEquivalenceMethodAxis, "Matched by file contents",
                "The files these commits touch are identical on both branches. How they got "
                    + "there was not established."
            )
        default:
            return unrecognised(
                token, worktreeEquivalenceMethodAxis, "Unrecognised match method",
                "The CLI reported a way of matching work this app has no wording for."
            )
        }
    }

    // MARK: - Resolved command-line tool (HORO-1466)

    static let cliAxis = "Command-line tool"

    /// Where the resolved binary was found, as a phrase that completes "found
    /// …". Not a CLI token: `GlomerisExecutableSource` is this app's own enum,
    /// and the wording lives here for the same reason every other display
    /// string does — so there is one place to read to know what the app says.
    ///
    /// The directory is named in the PATH and install-directory cases because
    /// that is the fact worth having: two `glomeris` binaries on one machine
    /// differing only by directory is the ordinary case, not an exotic one.
    static func cliSource(_ source: GlomerisExecutableSource) -> String {
        switch source {
        case .bundled:
            return "shipped inside this app"
        case .pathEntry(let directory):
            return "on your PATH, in \(directory)"
        case .knownInstallDirectory(let directory):
            return "installed in \(directory)"
        }
    }

    /// Whether the resolved binary is the one this app was built against.
    ///
    /// Every explanation names the path, because "something is wrong with the
    /// CLI" is not actionable and was in effect what the product said before
    /// this ticket: the path existed only inside the not-found error. A user
    /// told which file is in use can go and look at it.
    ///
    /// `notDeclared` is deliberately `.unknown` rather than `.caution`. A
    /// locally built app embeds no CLI and stamps no expected hash, so this is
    /// the normal state for every developer build — colouring it as a warning
    /// would train the one audience that reads this card to ignore it, and the
    /// state genuinely is "cannot say", not "bad".
    static func cliExpectation(
        _ expectation: GlomerisCliExpectation,
        path: String
    ) -> GlomerisTerm {
        switch expectation {
        case .matches:
            return GlomerisTerm(
                token: "matches",
                axis: cliAxis,
                title: "Matches this app",
                explanation: "Glomeris is running \(path), which is the build this app ships.",
                symbolName: "checkmark.seal.fill",
                tone: .positive
            )
        case .differs:
            return GlomerisTerm(
                token: "differs",
                axis: cliAxis,
                title: "Not the build this app ships",
                explanation: "Glomeris is running \(path), which is not the build this app "
                    + "ships. What it does may differ from what this app describes.",
                symbolName: "exclamationmark.triangle.fill",
                tone: .warning
            )
        case .notDeclared:
            return GlomerisTerm(
                token: "not_declared",
                axis: cliAxis,
                title: "Nothing to compare against",
                explanation: "Glomeris is running \(path). This app does not record which "
                    + "build it was made against, so that cannot be checked — locally built "
                    + "apps include no copy of the tool and find one on this machine.",
                symbolName: "questionmark.circle",
                tone: .unknown
            )
        case .notComparable:
            return GlomerisTerm(
                token: "not_comparable",
                axis: cliAxis,
                title: "Cannot be checked",
                explanation: "Glomeris is running \(path), but its contents could not be "
                    + "read, so it cannot be checked against the build this app ships.",
                symbolName: "questionmark.circle",
                tone: .unknown
            )
        }
    }

    // MARK: - Eligibility (`DetectReport.eligibility` / `RecoveryPreviewReport.eligibility`,
    // HORO-1828, `src/reporting/eligibility.rs` `EligibilityVerdict::as_str`)

    static let eligibilityAxis = "Eligibility"

    /// What, if anything, there is for the user to do right now. The whole
    /// point of this axis (HORO-1828) is to answer, within the first
    /// glance, whether an empty or all-guarded candidate list is a real
    /// clean bill of health or something less reassuring.
    static func eligibility(_ token: String) -> GlomerisTerm {
        switch token {
        case "discovery_incomplete":
            return term(
                token, eligibilityAxis, "Scan did not finish",
                "Part of the search failed or was never run, so this cannot say "
                    + "what is or is not eligible yet.",
                "questionmark.circle.fill", .unknown
            )
        case "unknown":
            return term(
                token, eligibilityAxis, "Not enough evidence",
                "Nothing is automatically eligible, and at least one item's evidence "
                    + "is too thin to judge at all.",
                "questionmark.circle.fill", .unknown
            )
        case "nothing_eligible":
            return term(
                token, eligibilityAxis, "Nothing eligible right now",
                "The scan finished and found nothing Glomeris can reclaim "
                    + "without your confirmation.",
                "checkmark.circle", .neutral
            )
        case "eligible":
            return term(
                token, eligibilityAxis, "Something is eligible",
                "At least one item can be reclaimed right now without asking.",
                "checkmark.circle.fill", .positive
            )
        default:
            return unrecognised(
                token, eligibilityAxis, "Unrecognised eligibility state",
                "The CLI reported an eligibility state this app has no wording for."
            )
        }
    }

    // MARK: - Feasibility (`RecoveryPreviewReport.feasibility.verdict`, HORO-1827/
    // HORO-1828, `src/monitor/feasibility.rs` `FeasibilityVerdict::tag`)

    static let feasibilityAxis = "Goal feasibility"

    /// Whether the user's target free-space goal is reachable, and by what
    /// means, honestly accounting for observed stability. Never a
    /// guarantee — see the Rust side's own doc comment on
    /// `FeasibilityVerdict` for why every variant here is "estimate", not
    /// "promise".
    static func feasibility(_ token: String) -> GlomerisTerm {
        switch token {
        case "insufficient_observation":
            return term(
                token, feasibilityAxis, "Not enough history yet",
                "Capacity sampling has not run long enough (or is off) to make an "
                    + "honest feasibility claim.",
                "clock.fill", .unknown
            )
        case "already_at_goal":
            return term(
                token, feasibilityAxis, "Already there",
                "Current free space already meets the goal. There is nothing to recover.",
                "checkmark.circle.fill", .positive
            )
        case "reachable_auto_safe":
            return term(
                token, feasibilityAxis, "Reachable without asking",
                "The space Glomeris can reclaim automatically is estimated to cover the goal.",
                "checkmark.shield.fill", .positive
            )
        case "reachable_requires_consent":
            return term(
                token, feasibilityAxis, "Reachable with your OK",
                "Reaching the goal needs your confirmation on at least one item — "
                    + "it is not automatic.",
                "hand.raised.fill", .caution
            )
        case "unreachable":
            return term(
                token, feasibilityAxis, "Not reachable today",
                "Even every known byte, safe or not, does not cover the goal by any "
                    + "means Glomeris knows about.",
                "exclamationmark.triangle.fill", .warning
            )
        default:
            return unrecognised(
                token, feasibilityAxis, "Unrecognised feasibility state",
                "The CLI reported a feasibility state this app has no wording for."
            )
        }
    }

    // MARK: - Table helpers

    // MARK: - Refusal source (`refusal_source`, HORO-1828,
    // `src/actionability.rs` `RefusalSource::as_str`)

    static let refusalSourceAxis = "Refusal source"

    /// *Why* a resource is not executable, as a stable category — separate
    /// from `refusalReason`'s free sentence, which stays rendered verbatim
    /// elsewhere and is never parsed. Shown only beside the Clean button's
    /// disabled state, never used to decide whether it is enabled — see
    /// `scripts/check-no-policy-label-branching.sh`, which treats this
    /// token the same as `policyLabel`/`eligibility`.
    static func refusalSource(_ token: String) -> GlomerisTerm {
        switch token {
        case "policy_protected":
            return term(
                token, refusalSourceAxis, "Protected by policy",
                "Policy classified this resource as Protected, so it was never "
                    + "even planned.",
                "lock.shield.fill", .guarded
            )
        case "no_registered_action":
            return term(
                token, refusalSourceAxis, "No cleanup action exists",
                "Glomeris has no registered action for this resource kind at all.",
                "questionmark.circle.fill", .unknown
            )
        case "action_cannot_plan":
            return term(
                token, refusalSourceAxis, "Action refused this resource",
                "A cleanup action exists for this kind, but it could not build a "
                    + "plan for this specific resource, or the executor's own "
                    + "structural rule rejected the plan on sight.",
                "exclamationmark.triangle.fill", .caution
            )
        default:
            return unrecognised(
                token, refusalSourceAxis, "Unrecognised refusal source",
                "The CLI reported a refusal source this app has no wording for."
            )
        }
    }

    // MARK: - Process claim (`holders[].claim`, HORO-1823/HORO-1828,
    // `src/reporting/dto.rs` `process_claim_label`)

    static let processClaimAxis = "Process claim"

    /// Explanation only, for one holder's own identity — never a policy
    /// input (see `src/evidence/correlate/process_identity.rs`
    /// `derive_claim`'s doc comment: attaching a claim can only add words
    /// to a report, never remove or add a veto). In particular,
    /// `abandoned_candidate` is never a reason to delete anything on its
    /// own: Glomeris has no kill authority, and a holder's mere presence
    /// already vetoes regardless of which claim it carries.
    static func processClaim(_ token: String) -> GlomerisTerm {
        switch token {
        case "active":
            return term(
                token, processClaimAxis, "Actively working",
                "This process is making progress right now (requires multi-sample "
                    + "history; not emitted by a single scan).",
                "bolt.fill", .neutral
            )
        case "idle_but_valid":
            return term(
                token, processClaimAxis, "Idle, but supervised",
                "Alive and supervised by launchd, with no progress observed yet. "
                    + "A normal state for a daemon, not a stall.",
                "checkmark.circle", .neutral
            )
        case "stalled":
            return term(
                token, processClaimAxis, "Stalled",
                "Same identity across a sampling window with no progress, still "
                    + "holding the resource (requires multi-sample history; not "
                    + "emitted by a single scan).",
                "pause.circle", .caution
            )
        case "abandoned_candidate":
            return term(
                token, processClaimAxis, "Looks abandoned",
                "No supervisor and no progress across samples — worth a human "
                    + "look, never a reason Glomeris deletes anything on its own.",
                "questionmark.circle.fill", .caution
            )
        case "unknown":
            return term(
                token, processClaimAxis, "Not established",
                "A probe failed, the identity could not be confirmed, or this is "
                    + "a single-pass scan with nothing yet to compare. The holder "
                    + "still counts as active use either way.",
                "questionmark.circle", .unknown
            )
        default:
            return unrecognised(
                token, processClaimAxis, "Unrecognised process claim",
                "The CLI reported a process claim this app has no wording for."
            )
        }
    }

    // MARK: - Cargo target scope (`cargo_target.scope`, HORO-1824/HORO-1828,
    // `src/reporting/dto.rs` `target_scope_tag`)

    static let targetScopeAxis = "Build cache scope"

    static func targetScope(_ token: String) -> GlomerisTerm {
        switch token {
        case "local":
            return term(
                token, targetScopeAxis, "This project's own cache",
                "Cargo resolves this target directory to this project alone.",
                "shippingbox", .neutral
            )
        case "orphan":
            return term(
                token, targetScopeAxis, "Leftover, unreferenced",
                "Cargo's configuration for this project resolves elsewhere now — "
                    + "nothing points at this directory any more.",
                "shippingbox.fill", .neutral
            )
        case "redirected":
            return term(
                token, targetScopeAxis, "Shared with other projects",
                "Cargo resolves this target directory outside this project, so an "
                    + "unbounded, unenumerable set of other workspaces may share it. "
                    + "Never offered without confirmation, and never pre-authorized.",
                "arrow.triangle.branch", .guarded
            )
        case "unknown":
            return term(
                token, targetScopeAxis, "Could not be determined",
                "Cargo's own metadata could not be read, so the ownership "
                    + "relationship is unknown rather than clean.",
                "questionmark.circle.fill", .unknown
            )
        default:
            return unrecognised(
                token, targetScopeAxis, "Unrecognised build cache scope",
                "The CLI reported a Cargo target scope this app has no wording for."
            )
        }
    }

    // MARK: - Git state (`git`, HORO-1828)

    static let gitAxis = "Git"

    /// The precise wording for the `git_worktree_dirty` reason code
    /// (HORO-1828), given the real `dirty`/`linkedWorktree` booleans
    /// `ExplainReportDto.git` carries. This is the fix for a real bug: the
    /// generic `reason("git_worktree_dirty")` entry above cannot know
    /// which of the two was actually true, so it used to say "The
    /// surrounding repository has uncommitted work" even when the only
    /// true fact was that this is a linked worktree with nothing dirty.
    ///
    /// `classify` fires `GitWorktreeDirty` on `dirty || worktree`
    /// (`src/policy/engine.rs`), so at least one of the two is true
    /// whenever this is called for that reason code; all three branches
    /// below are reachable.
    static func gitWorktreeDirtyWording(git: GitExplainReportDto?) -> GlomerisTerm {
        guard let git, git.probe == "observed" else {
            return prose(
                "git_worktree_dirty", reasonAxis, "Working tree not settled",
                "Either the repository has uncommitted work, or this is a linked "
                    + "worktree — Git state could not be re-confirmed here."
            )
        }
        switch (git.dirty, git.linkedWorktree) {
        case (true, true):
            return prose(
                "git_worktree_dirty", reasonAxis, "Uncommitted work, in a linked worktree",
                "The surrounding repository has uncommitted changes, and this is "
                    + "a linked worktree rather than the main checkout."
            )
        case (true, false):
            return prose(
                "git_worktree_dirty", reasonAxis, "Uncommitted changes nearby",
                "The surrounding repository has uncommitted work."
            )
        case (false, true):
            return prose(
                "git_worktree_dirty", reasonAxis, "In a linked worktree",
                "This sits inside a `git worktree add` sibling, not the main "
                    + "checkout — nothing here is reported as dirty."
            )
        case (false, false):
            // `classify` would not have fired this reason code with both
            // false — reachable only if a caller mismatches the reason
            // list against a different `git` snapshot. Worded honestly
            // rather than asserted away.
            return prose(
                "git_worktree_dirty", reasonAxis, "Working tree not settled",
                "Neither uncommitted changes nor a linked worktree was observed "
                    + "for this specific snapshot."
            )
        }
    }

    // MARK: - Holder relation (`holders[].relation`/`holder_probes[].relation`,
    // HORO-1828, `src/reporting/dto.rs` `HolderRelation::as_str`)

    static let holderRelationAxis = "Holder relation"

    /// Which evidence list a holder (or an unavailable probe) came from.
    /// Prose, not a chip: this is a label on a list row, not a state
    /// worth a badge of its own.
    static func holderRelation(_ token: String) -> GlomerisTerm {
        switch token {
        case "open_file":
            return prose(
                token, holderRelationAxis, "Has it open",
                "A process has this resource open as a file."
            )
        case "cwd":
            return prose(
                token, holderRelationAxis, "Current directory",
                "A process's current working directory is inside this resource."
            )
        case "executable":
            return prose(
                token, holderRelationAxis, "Running from here",
                "A process is currently running from inside this resource."
            )
        default:
            return unrecognised(
                token, holderRelationAxis, "Unrecognised holder relation",
                "The CLI reported a holder relation this app has no wording for."
            )
        }
    }

    // MARK: - Provenance (`holders[].provenance`/`cargo_target.provenance`/
    // `executable_dependency.references[].provenance`, HORO-1828/HORO-1825,
    // `src/reporting/dto.rs` `provenance_tag`)

    static let provenanceAxis = "Provenance"

    /// Whether a fact came straight from a recognized source
    /// (`"observed"`) or was derived by resolving a bare command name
    /// against Glomeris's own `PATH` (`"inferred"`) — see
    /// `crate::evidence::Provenance`'s own doc comment for why `"inferred"`
    /// is never sufficient on its own to conclude a clean negative.
    static func provenance(_ token: String) -> GlomerisTerm {
        switch token {
        case "observed":
            return prose(
                token, provenanceAxis, "Observed directly",
                "Read straight from a recognized source or probe."
            )
        case "inferred":
            return prose(
                token, provenanceAxis, "Inferred",
                "Derived — resolved from a bare name, or computed from an "
                    + "already-observed fact rather than read directly."
            )
        default:
            return unrecognised(
                token, provenanceAxis, "Unrecognised provenance",
                "The CLI reported a provenance this app has no wording for."
            )
        }
    }

    // MARK: - Dependency source (`executable_dependency.references[].source`/
    // `.unresolved[].source`, HORO-1828/HORO-1825 §4.3,
    // `src/evidence/model.rs` `SourceTag::as_str`)

    static let dependencySourceAxis = "Dependency source"

    /// Which recognized config or probe a dependency reference came from.
    /// Prose: this is detail inside a drill-down list, not a state worth
    /// a badge.
    static func dependencySource(_ token: String) -> GlomerisTerm {
        switch token {
        case "claude_user_settings":
            return prose(
                token, dependencySourceAxis, "Claude user settings",
                "A hook entry in the user-level Claude Code settings file."
            )
        case "claude_user_local":
            return prose(
                token, dependencySourceAxis, "Claude user local settings",
                "A hook entry in the user-level local-only settings file."
            )
        case "claude_managed":
            return prose(
                token, dependencySourceAxis, "Claude managed settings",
                "A hook entry in an organization-managed settings file."
            )
        case "claude_project":
            return prose(
                token, dependencySourceAxis, "Claude project settings",
                "A hook entry in one of the configured project roots' own settings."
            )
        case "codex_hooks":
            return prose(
                token, dependencySourceAxis, "Codex hooks",
                "A hook entry in Codex's own configuration."
            )
        case "codex_notify":
            return prose(
                token, dependencySourceAxis, "Codex notify",
                "A `notify` command in Codex's own configuration."
            )
        case "launch_agent":
            return prose(
                token, dependencySourceAxis, "LaunchAgent",
                "A macOS LaunchAgent's `Program`/`ProgramArguments`."
            )
        case "path_entry":
            return prose(
                token, dependencySourceAxis, "PATH entry",
                "Resolved by searching Glomeris's own `PATH`."
            )
        case "running_processes":
            return prose(
                token, dependencySourceAxis, "Running processes",
                "A currently-running process, not a config file at all."
            )
        default:
            return unrecognised(
                token, dependencySourceAxis, "Unrecognised dependency source",
                "The CLI reported a dependency source this app has no wording for."
            )
        }
    }

    // MARK: - Unresolved kind (`executable_dependency.unresolved[].kind`,
    // HORO-1828/HORO-1825 §4.3, `src/reporting/dto.rs` `unresolved_ref_kind`)

    static let unresolvedKindAxis = "Unresolved reason"

    /// Why one dependency reference could not be cleared to a confirmed
    /// in/out verdict — always a fail-closed catch, never a clean
    /// negative. Prose: detail inside a drill-down list.
    static func unresolvedKind(_ token: String) -> GlomerisTerm {
        switch token {
        case "non_inspectable":
            return prose(
                token, unresolvedKindAxis, "Could not be inspected",
                "The command contained a shell metacharacter, an unbalanced "
                    + "quote, or an argument with no defined resolution directory."
            )
        case "not_on_path":
            return prose(
                token, unresolvedKindAxis, "Not found on PATH",
                "A bare command name did not resolve against Glomeris's own PATH."
            )
        case "path_resolution_divergent":
            return prose(
                token, unresolvedKindAxis, "PATH may differ at runtime",
                "The name resolved against Glomeris's own PATH, but the hook "
                    + "runtime's actual PATH may differ, so that is not enough "
                    + "to conclude a clean negative."
            )
        case "source_unreadable":
            return prose(
                token, unresolvedKindAxis, "Source could not be read",
                "A recognized source file exists but could not be read or parsed."
            )
        case "symlink_loop_or_too_deep":
            return prose(
                token, unresolvedKindAxis, "Symlink loop or too deep",
                "The symlink chain looped or exceeded the bound Glomeris follows."
            )
        case "path_resolution_indeterminate":
            return prose(
                token, unresolvedKindAxis, "Could not be resolved",
                "An intermediate directory in the path does not exist, so it "
                    + "cannot be canonicalized to check whether it lands inside "
                    + "this resource."
            )
        case "malformed_schema":
            return prose(
                token, unresolvedKindAxis, "Malformed entry",
                "A recognized source's file was read, but one entry inside it "
                    + "did not match the expected shape."
            )
        case "restat_failed":
            return prose(
                token, unresolvedKindAxis, "Could not be re-checked",
                "A post-action re-check of this one dependency's own path "
                    + "failed for a reason that is not a confirmed absence."
            )
        case "identity_unconfirmed":
            return prose(
                token, unresolvedKindAxis, "Confirmed, identity unconfirmed",
                "This reference resolved to a file inside the resource, but "
                    + "that file's own identity could not be checked."
            )
        default:
            return unrecognised(
                token, unresolvedKindAxis, "Unrecognised unresolved reason",
                "The CLI reported an unresolved-reference kind this app has no "
                    + "wording for."
            )
        }
    }

    private static func term(
        _ token: String,
        _ axis: String,
        _ title: String,
        _ explanation: String,
        _ symbolName: String,
        _ tone: GlomerisTone
    ) -> GlomerisTerm {
        GlomerisTerm(
            token: token,
            axis: axis,
            title: title,
            explanation: explanation,
            symbolName: symbolName,
            tone: tone
        )
    }

    private static func prose(
        _ token: String,
        _ axis: String,
        _ title: String,
        _ explanation: String
    ) -> GlomerisTerm {
        GlomerisTerm(
            token: token,
            axis: axis,
            title: title,
            explanation: explanation,
            symbolName: nil,
            tone: .neutral
        )
    }

    /// Fallback for a token no table recognises. Deliberately never
    /// `.positive` and never reassuring: a newer CLI, a corrupted field or
    /// a typo must surface as "we do not know what this is", with the raw
    /// token still shown beside it so it can be reported.
    private static func unrecognised(
        _ token: String,
        _ axis: String,
        _ title: String,
        _ explanation: String
    ) -> GlomerisTerm {
        GlomerisTerm(
            token: token,
            axis: axis,
            title: title,
            explanation: explanation,
            symbolName: "questionmark.diamond.fill",
            tone: .unknown
        )
    }
}
