//! Emergency recovery mode (HORO-953): a DEGRADED product path that must
//! run and produce a useful result even when SQLite/history/log writes
//! fail, there is no network, there is no LLM provider configured, and
//! there is no GUI. This is not `free --target` with a flag — see this
//! ticket's PR description "Known limitations" for what "useful result"
//! honestly means today.
//!
//! Canonical safety invariant (unchanged here): AI can recommend. Policy
//! decides. Executor verifies. Filesystem reality wins. Emergency
//! pressure is NOT permission to weaken that invariant — this module
//! reuses [`crate::policy::classify`]/[`crate::policy::approval::authorize`] and
//! [`crate::executor::execute`] exactly as-is, and never references
//! anything network- or LLM-related. There is nothing in this file's
//! production code (the part above its own test module) for the
//! `module_never_references_network_or_llm_types` test below to find.
//!
//! ## Deliberate MVP scope decisions
//!
//! - No interactive `Ask` handling. A degraded, no-time,
//!   no-mechanism-for-consent path can only auto-execute
//!   [`crate::policy::PolicyClass::AutoSafe`] candidates; everything else
//!   (`Ask`, `Protected`) is correctly refused and counted in
//!   [`EmergencyReport::denied_candidates`], never escalated to
//!   interactive consent. This is a deliberate MVP choice, not an
//!   oversight.
//! - Bounded, cheap discovery only: candidates come from
//!   [`crate::detectors::DetectorRegistry::discover_all`] (already
//!   bounded/shallow), never from the scanner's full, still-potentially-
//!   slow filesystem walk.
//!
//! ## Known limitations
//!
//! - **Preallocated emergency reserve file: deferred, not implemented.**
//!   The originating ticket names a "preallocated emergency reserve
//!   file" as an experimental/optional idea and is explicit that it
//!   should be rejected or deferred without reliable measured evidence —
//!   and that building that evidence is itself out of scope for this
//!   pass. This module does not implement it.
//! - ~~**The candidate loop still frees nothing via a real
//!   detector-produced candidate today.**~~ Resolved upstream by HORO-994,
//!   with no change needed here, exactly as this bullet predicted:
//!   `executor::build_fresh_evidence` now reuses the same bounded size
//!   estimate for `reclaimable_bytes` that it already used for
//!   `logical_bytes`, instead of hardcoding that field back to
//!   `Unavailable(NotAttempted)` and so aborting every real `AutoSafe`
//!   approval inside deletion-time revalidation. The candidate loop
//!   therefore reclaims real bytes today, and the
//!   self-owned-disposable-state step (step 1) is no longer the only path
//!   that does. Proven end to end against a disposable fixture by
//!   `tests/golden_chain_execute.rs`.
//! - **Near-zero-real-disk-space testing was not performed.** Actually
//!   driving a test machine's free space to near zero is destructive to
//!   that machine and was judged not worth the risk for this pass. Fault
//!   injection via fakes (an always-failing `EvidenceCollector`, a
//!   nonexistent self-state path, …) exercises the equivalent failure
//!   modes without that risk.
//!
//!   This list used to name a persistence fake too. HORO-1467 removed both
//!   of this module's local `PersistenceBackend` fakes along with the
//!   pressure-history write they injected faults into. (The similarly named
//!   `monitor::persistence::AlwaysFailingPersistence` is a
//!   different, shared fake, still used by `monitor::poller`'s tests, and
//!   untouched.) The contract they protected — a failure in this module's
//!   best-effort tail must never stop the run or lose step 1's reclamation
//!   — still holds, and now holds structurally rather than by test: the
//!   only remaining best-effort tail is `append_emergency_audit_record`
//!   (private, below), which discards its `Result` outright and so has no
//!   failure path into the report at all.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::actions::ActionRegistry;
use crate::detectors::{DetectorRegistry, DetectorStatus, DiscoveryContext};
use crate::evidence::correlate::{merge_into, EvidenceCollector, ProbeBudget};
use crate::evidence::model::{Evidence, ResourceKind};
use crate::evidence::probe::ProbeOutcome;
use crate::executor::{execute, ExecutionOutcome, ExecutionReport};
use crate::monitor::persistence::{append_audit_record, ActionSource, AuditRecord};
use crate::policy::approval::authorize;
use crate::policy::{classify, PolicyClass, PolicyConfig};
use crate::reporting::policy_label::{label_for, PolicyLabel};

/// Per-`collect()` probe timeout used while revalidating one emergency
/// candidate. Kept short — unlike [`crate::executor`]'s own internal 5s
/// revalidation budget (not configurable from here), emergency mode's
/// whole point is bounded, fast operation under pressure. A single
/// `collect()` call may still spend up to roughly `timeout * 4` wall time
/// in the worst case (see [`crate::evidence::correlate`]'s own docs) —
/// accepted as a known bound, not eliminated, given a caller-enforced
/// wall-clock deadline around the whole candidate loop regardless.
const CANDIDATE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Bound on how many error strings [`EmergencyReport`] retains — mirrors
/// [`crate::evidence::model::Evidence::push_source`]'s bounded-provenance
/// convention: this report must stay printable/bounded even in a
/// pathological run where nearly everything fails.
const MAX_ERRORS: usize = 8;

/// Result of one `glomeris emergency` run. Every field is a plain,
/// dependency-free primitive (`u32`/`u64`/`String`) so this stays
/// printable even if every other subsystem in the process has failed —
/// see the `Display` impl below. Deliberately has no `serde` impl (not
/// needed for this ticket's scope, per its own instructions).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmergencyReport {
    pub actions_attempted: u32,
    pub actions_succeeded: u32,
    pub total_bytes_freed: u64,
    /// Protected/ambiguous candidates correctly refused — i.e. every
    /// candidate whose [`crate::policy::classify`] result was not
    /// `AutoSafe`. Never incremented for an unrelated wiring gap (e.g. no
    /// registered action for an `AutoSafe` kind) — those go to `errors`
    /// instead, so this field stays a clean read of "policy said no".
    pub denied_candidates: u32,
    /// Non-fatal errors encountered along the way (e.g. a persistence
    /// write failure) — reported, never fatal. Bounded internally so an
    /// adversarial run can't grow this field unboundedly.
    pub errors: Vec<String>,
    /// Detectors that FAILED during discovery, as `"<detector id>: <reason>"`.
    ///
    /// Separate from `errors` on purpose (HORO-1484). `errors` is advisory
    /// context that `EmergencyReport::push_error` is free to drop once it
    /// reaches [`MAX_ERRORS`]; a failed detector is not advisory — it is the
    /// reason the rest of this report cannot be read as a complete account of
    /// what was available to reclaim. Non-empty means discovery was
    /// incomplete, so `actions_attempted: 0` does not mean "there was nothing
    /// to do", only "nothing was found by the detectors that answered".
    ///
    /// Deliberately not truncated. `discover_all` walks the registry once and
    /// yields at most one status per detector, so this is already bounded by
    /// the registry's size; bounding it a second time would mean a run could
    /// silently drop the very fact that it searched incompletely, which is
    /// the defect this field exists to fix.
    ///
    /// `ToolAbsent` is deliberately excluded: a tool that is not installed is
    /// normal, expected state, and the detector answered correctly.
    pub detector_failures: Vec<String>,
    /// Detectors that never examined anything, as bare detector ids, because
    /// what they examine has not been configured (HORO-1576).
    ///
    /// A second list rather than more entries in `detector_failures`, for the
    /// same reason that field is separate from `errors`: nothing went wrong
    /// here. A run that reports one of these did not break — it was never
    /// pointed at the directories this detector reads — and calling that a
    /// failure on a default installation would report a malfunction to every
    /// user who has not configured a project root yet.
    ///
    /// Read together with `detector_failures` for one question only: whether
    /// the counts above are a complete account. For that, the two are
    /// equivalent, and both make them incomplete.
    ///
    /// Bounded by the registry's size for the same reason, and truncated for
    /// the same reason: not at all.
    pub detectors_not_examined: Vec<String>,
}

impl EmergencyReport {
    /// Push a non-fatal error message, silently dropping it once `errors`
    /// has reached [`MAX_ERRORS`] — errors are advisory context for a
    /// human reading the report, not a field a caller should rely on
    /// being exhaustive.
    fn push_error(&mut self, message: impl Into<String>) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(message.into());
        }
    }
}

impl std::fmt::Display for EmergencyReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "glomeris emergency report:")?;
        writeln!(f, "  actions attempted: {}", self.actions_attempted)?;
        writeln!(f, "  actions succeeded: {}", self.actions_succeeded)?;
        writeln!(f, "  bytes freed:       {}", self.total_bytes_freed)?;
        writeln!(f, "  candidates denied: {}", self.denied_candidates)?;
        // Printed before `errors`, and unconditionally when non-empty: the
        // numbers above are a count of what was found, and without this line
        // a partial search reads exactly like a complete one that found
        // nothing (HORO-1484).
        if !self.detector_failures.is_empty() {
            writeln!(
                f,
                "  discovery incomplete: {} detector(s) failed, so the counts above \
                 are not a complete account of what could be reclaimed",
                self.detector_failures.len()
            )?;
            for failure in &self.detector_failures {
                writeln!(f, "    - {failure}")?;
            }
        }
        // A separate line from the one above, and worded as a gap rather than
        // a fault, because it is one: these detectors were given nothing to
        // look at (HORO-1576). Folding the two counts into one "discovery
        // incomplete" line would tell a user on a default installation that
        // something failed.
        if !self.detectors_not_examined.is_empty() {
            writeln!(
                f,
                "  not examined: {} detector(s) had nothing configured to look at, so the \
                 counts above do not cover them",
                self.detectors_not_examined.len()
            )?;
            for detector in &self.detectors_not_examined {
                writeln!(f, "    - {detector}")?;
            }
        }
        if self.errors.is_empty() {
            writeln!(f, "  errors:            none")
        } else {
            writeln!(f, "  errors ({}):", self.errors.len())?;
            for err in &self.errors {
                writeln!(f, "    - {err}")?;
            }
            Ok(())
        }
    }
}

/// Frees the tool's own disposable state — today, the best-effort
/// pressure-history file [`crate::monitor::persistence::FilePersistence`]
/// appends to (see `main.rs`'s `daemon_run` for the real, production
/// path). This runs FIRST, unconditionally, and is never gated on
/// [`crate::policy::classify`]: it is not a developer resource under
/// policy's purview, it is this tool's own append-only log, and deleting
/// it is safe by construction — the worst outcome is losing pressure
/// history, never a build artifact or a developer's data.
///
/// A missing file is not an error — this function silently does nothing
/// rather than fabricating work, exactly as this ticket asks: "if no such
/// self-owned disposable state exists/it's already minimal, just move
/// on, don't fabricate work."
///
/// HORO-1468: every deletion attempt this function makes is appended to
/// `audit_log_path`. It used to be the one deletion in the whole product
/// that left no trace there — `process_candidate` records each candidate it
/// executes, and this step, which needs no policy approval and no evidence
/// and runs before anything else, recorded nothing. The run's own
/// [`EmergencyReport`] counted it, but that goes to stdout and is gone when
/// the terminal scrolls, so a user asking `glomeris actions history` "what
/// deleted my pressure history?" got an answer that did not contain it.
/// Auditing an unaudited privileged action is worth more than auditing a
/// gated one.
fn free_self_owned_disposable_state(
    path: &Path,
    report: &mut EmergencyReport,
    audit_log_path: &Path,
    now: SystemTime,
) {
    let metadata = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            report.push_error(format!(
                "failed to stat self-owned disposable state {}: {e}",
                path.display()
            ));
            return;
        }
    };

    let size = metadata.len();
    report.actions_attempted += 1;
    // Audited on exactly the paths that charge `actions_attempted` above,
    // and never on the two early returns before it: a file that is not
    // there and a file that could not be stat'd are both states in which
    // nothing was deleted, and a row saying otherwise would make the audit
    // trail describe work that never happened — the same fabrication
    // HORO-1467 removed from the pressure history.
    match fs::remove_file(path) {
        Ok(()) => {
            report.actions_succeeded += 1;
            report.total_bytes_freed += size;
            append_self_state_audit_record(path, "succeeded", Some(size), audit_log_path, now);
        }
        Err(e) => {
            report.push_error(format!(
                "failed to remove self-owned disposable state {}: {e}",
                path.display()
            ));
            // Recorded too, with no byte count: "emergency mode tried to
            // delete this and could not" is a fact worth keeping, and a
            // failed attempt that vanished from the log while a successful
            // one appeared would make the trail read as though the file
            // were only ever deleted cleanly.
            append_self_state_audit_record(path, "failed", None, audit_log_path, now);
        }
    }
}

/// [`AuditRecord::action_id`] for the step-1 deletion. Deliberately NOT an
/// [`crate::actions::ActionRegistry`] id, because there is no registered
/// action for this and inventing one would imply a policy-governed cleanup
/// of a developer resource. Every registry id is named for the third-party
/// tool it cleans (`cargo.clean.target_dir`, `homebrew.cleanup.cache`), so
/// the `glomeris.` prefix is what tells a reader the tool acted on itself.
const SELF_STATE_ACTION_ID: &str = "glomeris.self_state.free";

/// Appends one [`AuditRecord`] for the step-1 deletion, discarding the
/// `Result` exactly as [`append_emergency_audit_record`] does and for the
/// same reason: this is a degraded low-disk path, an audit append is the
/// kind of write that fails there, and a failure to log must never change
/// what the report says was done.
///
/// Two field choices are deliberate.
///
/// `policy_label` is [`PolicyLabel::NotPolicyGoverned`] (HORO-1468) because
/// every other label would assert that [`crate::policy::classify`] ran and
/// cleared this, and it never ran at all. `AUTO_SAFE` in particular would
/// be the worst available lie: it is the label that means "evidence shows a
/// tool can recreate this and nothing is using it", and no evidence was
/// collected here.
///
/// `resource_id` is the bare path, not the `kind_tag:locator` shape
/// [`crate::evidence::ResourceId`] renders. This file has no
/// [`crate::evidence::ResourceKind`] — it is not a discoverable developer
/// resource, and adding a kind for it would put the tool's own log inside
/// the vocabulary detectors and policy range over. The macOS history view
/// renders this field verbatim as a path either way.
fn append_self_state_audit_record(
    path: &Path,
    outcome: &str,
    reclaimed_bytes: Option<u64>,
    audit_log_path: &Path,
    now: SystemTime,
) {
    let record = AuditRecord {
        timestamp: now
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        action_id: SELF_STATE_ACTION_ID.to_string(),
        resource_id: path.display().to_string(),
        policy_label: PolicyLabel::NotPolicyGoverned.as_str().to_string(),
        outcome: outcome.to_string(),
        abort_reason: None,
        actual_reclaimed_bytes: reclaimed_bytes,
        source: ActionSource::Emergency.to_string(),
        // No model is consulted anywhere in this module (see its docs).
        model_rank: None,
        // This record is for the self-state deletion, which never goes
        // through `crate::executor::execute` at all -- there is no
        // host-integrity/volume-delta concept to report here.
        host_integrity_status: None,
        volume_free_delta: None,
    };
    let _ = append_audit_record(audit_log_path, &record);
}

/// Runs emergency recovery end to end. See the module docs for the
/// product requirement this exists to satisfy: it must run and produce a
/// useful result even when SQLite/history/log writes fail, there's no
/// network, no LLM provider, and no GUI.
///
/// Signature note: this deviates from a hypothetical minimal signature in
/// two ways, both required to make every failure mode this ticket must
/// fault-inject actually injectable from a test, per this crate's "fully
/// unit-testable with fakes" constraint:
/// - `discovery_ctx`/`self_state_path` are explicit parameters rather than
///   resolved internally from `$HOME` the way `main.rs`'s
///   `daemon_run`/`run_detect_command` do for the real binary — a test must
///   never depend on, or mutate, the developer's real home directory (this
///   repo's `CLAUDE.md`: "never depend on the developer's real home
///   directory contents in a test"). The real CLI wiring in `main.rs`
///   computes these the same way `daemon_run` does and passes them in.
/// - `#[allow(clippy::too_many_arguments)]`: eight parameters, every one
///   an independently fakeable seam — bundling them into a config struct
///   would only rename this list, not shrink it. Precedented in this
///   crate at `detectors::discovery_evidence`. `audit_log_path`
///   (HORO-1057) is one more such seam: a plain `&Path`, matching
///   `self_state_path`'s own shape, rather than an injected backend.
///
/// HORO-1467 removed a `persistence` seam and an `fs_stat` seam from this
/// list along with the pressure-history write they existed to serve. That
/// write was the only thing here that read filesystem usage, so emergency
/// mode no longer stats the volume at all. Note what that means: this
/// function does not verify that the disk is actually under pressure
/// before acting. It never did — the stat was only ever used to decorate
/// the record it wrote, never to gate anything — so this is an unchanged
/// property being made visible, not a new one. Gating is HORO-1468's
/// territory.
#[allow(clippy::too_many_arguments)]
pub fn run_emergency(
    collector: &dyn EvidenceCollector,
    registry: &DetectorRegistry,
    actions: &ActionRegistry,
    discovery_ctx: &DiscoveryContext,
    self_state_path: &Path,
    max_actions: u32,
    max_duration: Duration,
    audit_log_path: &Path,
) -> EmergencyReport {
    let start = Instant::now();
    let now = SystemTime::now();
    let mut report = EmergencyReport::default();

    // Step 1: free the tool's own disposable state first — the safest
    // possible thing to reclaim, and the only step here that does not
    // depend on detectors/policy/executor at all. It does depend on the
    // audit log since HORO-1468: being ungated is the reason it is the step
    // that most needs a record, not a reason it needs one least.
    free_self_owned_disposable_state(self_state_path, &mut report, audit_log_path, now);

    // Step 2: bounded, cheap candidate discovery — detectors only, never
    // the scanner's full filesystem walk (see module docs).
    let mut candidates: Vec<Evidence> = Vec::new();
    for (detector_id, status) in registry.discover_all(discovery_ctx) {
        match status {
            DetectorStatus::Found(evidences) => candidates.extend(evidences),
            // A detector's tool being absent is normal, expected state,
            // never an error (see `crate::detectors` module docs).
            DetectorStatus::ToolAbsent => {}
            // Likewise a tool that is installed but not answering: normal
            // state, and not a failure to report (HORO-1544). It does mean
            // this run saw none of that tool's resources, which is why the
            // outcome stays visible on the discovery surfaces rather than
            // being folded into `ToolAbsent`.
            DetectorStatus::ToolNotRunning => {}
            // Not a failure, and not an answer either: this detector was given
            // nothing to examine (HORO-1576). It gets its own field for the
            // same reason a failure does — it is a reason the counts in this
            // report are not the whole picture — and a *different* field from
            // a failure because nothing is broken.
            DetectorStatus::NotConfigured => {
                report
                    .detectors_not_examined
                    .push(detector_id.0.to_string());
            }
            // A failure goes to its own field, not to the bounded advisory
            // `errors` list: it names which detector did not answer, and it
            // must not be droppable by a run that also had eight unrelated
            // non-fatal errors (HORO-1484).
            DetectorStatus::Failed(message) => {
                report
                    .detector_failures
                    .push(format!("{}: {message}", detector_id.0));
            }
        }
    }

    process_candidates(
        candidates,
        collector,
        actions,
        now,
        max_actions,
        start,
        max_duration,
        &mut report,
        audit_log_path,
    );

    // No pressure-history write (HORO-1467). There used to be a step 3
    // here that appended a `PressureEvent` with both state fields
    // hardcoded to `EMERGENCY` and the used-percentage/free-byte figures
    // taken from a real stat. Its stated purpose was to record *that
    // emergency mode ran*, which is a different claim from *the disk was
    // in the emergency state*, and the pressure history's stream
    // semantics are the second: `monitor::poller` appends a row only
    // inside `if let Some(transition) = machine.observe(..)`, so every
    // legitimate row is an observed state change. Asserting the
    // classification to express "a command was invoked" produced rows
    // that contradicted their own measurements — the founder's DogFood
    // store holds `EMERGENCY EMERGENCY 79.58 100936183808`, i.e. "out of
    // space" with 94 GB free.
    //
    // Nothing is lost by dropping it. `append_emergency_audit_record`
    // (HORO-1057) already records the run in the stream meant for it,
    // with `source: "emergency"` and correct semantics. Classifying the
    // reading instead of asserting it was the other candidate fix and was
    // rejected: it would still emit a `from == to` row, which this stream
    // has no meaning for, and the history view would still render "went
    // from X to X".

    report
}

/// Builds an [`AuditRecord`] (HORO-1057, `source: "emergency"`) from a
/// real [`ExecutionReport`] and appends it to `audit_log_path`,
/// unconditionally discarding the `Result` — matching
/// [`crate::monitor::persistence::append_audit_record`]'s best-effort
/// contract: an audit-write failure must never influence this module's own
/// report bookkeeping. Since HORO-1467 removed the pressure-history write,
/// this is the only best-effort call left in this module, and the only
/// record that emergency mode ran. Never called for
/// [`ExecutionOutcome::DryRun`]'s tag,
/// since `execute()` never actually produces that variant (see this
/// module's own comment on that arm below).
fn append_emergency_audit_record(
    report: &ExecutionReport,
    policy_label: &'static str,
    audit_log_path: &Path,
    now: SystemTime,
) {
    let (outcome, abort_reason) = match &report.outcome {
        ExecutionOutcome::Succeeded => ("succeeded", None),
        ExecutionOutcome::Failed(_) => ("failed", None),
        ExecutionOutcome::AbortedByRevalidation(reason) => {
            ("aborted_by_revalidation", Some(format!("{reason:?}")))
        }
        ExecutionOutcome::DryRun => ("dry_run", None),
    };
    let record = AuditRecord {
        timestamp: now
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        action_id: report.action.0.to_string(),
        resource_id: report.resource.to_string(),
        policy_label: policy_label.to_string(),
        outcome: outcome.to_string(),
        abort_reason,
        actual_reclaimed_bytes: report.actual_reclaimed_bytes.observed().copied(),
        source: ActionSource::Emergency.to_string(),
        // Emergency mode never calls a model (see this module's docs).
        model_rank: None,
        host_integrity_status: report
            .host_integrity
            .as_ref()
            .map(|integrity| integrity.status.as_str().to_string()),
        volume_free_delta: report.volume_free_delta.observed().copied(),
    };
    let _ = append_audit_record(audit_log_path, &record);
}

/// Classifies and (only if `AutoSafe`) executes each candidate in
/// `evidences`, bounded by `max_actions` and `max_duration` (measured
/// from `loop_start`). One candidate's failure — at classification,
/// authorization, or execution — never stops the loop from reaching the
/// next candidate.
#[allow(clippy::too_many_arguments)]
fn process_candidates(
    evidences: Vec<Evidence>,
    collector: &dyn EvidenceCollector,
    actions: &ActionRegistry,
    now: SystemTime,
    max_actions: u32,
    loop_start: Instant,
    max_duration: Duration,
    report: &mut EmergencyReport,
    audit_log_path: &Path,
) {
    for evidence in evidences {
        if report.actions_attempted >= max_actions {
            break;
        }
        if loop_start.elapsed() >= max_duration {
            break;
        }
        process_candidate(evidence, collector, actions, now, report, audit_log_path);
    }
}

/// Classifies one detected candidate via the exact same
/// [`crate::policy::classify`] every other path in this crate uses, and
/// executes it via [`crate::executor::execute`] ONLY when that
/// classification is [`PolicyClass::AutoSafe`]. Never handles `Ask` —
/// there is no interactive consent mechanism in a degraded path (see
/// module docs) — and never executes `Protected`, which
/// [`crate::policy::approval::authorize`] refuses unconditionally anyway. This is a
/// deliberate MVP choice, not an oversight: emergency pressure is not
/// permission to weaken policy.
fn process_candidate(
    mut evidence: Evidence,
    collector: &dyn EvidenceCollector,
    actions: &ActionRegistry,
    now: SystemTime,
    report: &mut EmergencyReport,
    audit_log_path: &Path,
) {
    // Managed retirement requires the normal execution-lock capability and
    // its per-class authority. The degraded emergency path cannot supply it.
    if evidence.resource.kind.is_managed_resource() {
        report.denied_candidates += 1;
        return;
    }
    let correlation = collector.collect(
        &evidence.resource,
        ProbeBudget {
            timeout: CANDIDATE_PROBE_TIMEOUT,
        },
    );
    merge_into(&mut evidence, correlation);
    // Stamp with the freshly-correlated timestamp before classifying, same
    // as `executor::build_fresh_evidence` does — this is evidence we just
    // observed, so it is never stale by definition. It does NOT bypass
    // `classify`'s staleness gate for anything else: only this just-probed
    // snapshot gets the new timestamp, and every other check (Protected,
    // completeness, active-use, regenerability) still runs unmodified.
    evidence.collected_at = now;

    let cfg = PolicyConfig::default();
    let decision = classify(&evidence, &cfg, now);

    if decision.class != PolicyClass::AutoSafe {
        report.denied_candidates += 1;
        return;
    }

    let Some(action_id) = action_id_for_kind(evidence.resource.kind) else {
        // Not a policy denial — a wiring gap (an `AutoSafe` kind with no
        // registered cleanup action). Reported, never silently dropped,
        // but kept out of `denied_candidates` so that field stays a clean
        // read of "policy said no".
        report.push_error(format!(
            "no registered action for AutoSafe candidate {}",
            evidence.resource
        ));
        return;
    };
    let Some(action) = actions.get(action_id) else {
        report.push_error(format!(
            "action id {action_id} not found in registry for {}",
            evidence.resource
        ));
        return;
    };

    // An action being mapped to the kind is not the same claim as it being
    // runnable against THIS resource (HORO-1359). `action_id_for_kind` maps
    // `HomebrewCache` to `homebrew.cleanup.cache`, whose step carries no
    // scoped path, so `execute` refused it every time — and this function
    // had already charged `actions_attempted` for it by then. In a degraded
    // low-disk path that is one of very few attempts the run is allowed,
    // spent on an outcome that was certain in advance.
    //
    // Asked here rather than by narrowing the map: the map answers "which
    // action cleans this kind", which is a true and useful statement, and a
    // kind whose only action is unrunnable today may become runnable
    // without the map changing. Per this ticket's AC4 either form is
    // acceptable, and filtering at the caller keeps the two facts separate.
    //
    // Safe to plan at this point, and only at this point: the `AutoSafe`
    // check above has already returned for anything Protected, so this may
    // use the policy-free half of the predicate.
    if let Some(reason) = crate::actionability::plan_refusal(action, &evidence) {
        // Not `denied_candidates` — policy said yes. Reported as an error so
        // it is never silently dropped, and worded as an action that was
        // never eligible rather than one that failed, because the two mean
        // different things to whoever reads this report afterwards.
        report.push_error(format!(
            "action {action_id} is not eligible for {}: {reason}",
            evidence.resource
        ));
        return;
    }

    let fingerprint = evidence.fingerprint.clone();
    // Captured before `decision` is moved into `authorize` below —
    // HORO-1057's audit record needs the report-facing label for the
    // decision this candidate was actually authorized under.
    let policy_label = label_for(&decision).as_str();
    let Some(approval) = authorize(decision, fingerprint, None) else {
        // `authorize` never refuses an `AutoSafe` decision per its own
        // contract — defensive, not currently reachable.
        report.denied_candidates += 1;
        return;
    };

    report.actions_attempted += 1;
    // HORO-1826: volume-delta wiring deferred for the emergency path —
    // flagged in that ticket's PR rather than silently assumed done.
    // `None` reports `Unavailable(NotAttempted)`, never a fabricated
    // measurement.
    let exec_report = execute(action, &approval, collector, &cfg, now, None);
    // HORO-1057: best-effort audit-log append, AFTER the real outcome
    // above is already known. `append_emergency_audit_record` never
    // returns a `Result` its caller could (mis)handle — see that
    // function's doc comment for why an audit-write failure must never
    // influence this module's own bookkeeping below.
    append_emergency_audit_record(&exec_report, policy_label, audit_log_path, now);
    match exec_report.outcome {
        ExecutionOutcome::Succeeded => {
            report.actions_succeeded += 1;
            if let ProbeOutcome::Observed(bytes) = exec_report.actual_reclaimed_bytes {
                report.total_bytes_freed += bytes;
            }
        }
        ExecutionOutcome::Failed(message) => {
            report.push_error(format!("action {action_id} failed: {message}"));
        }
        ExecutionOutcome::AbortedByRevalidation(reason) => {
            // See this module's own "Known limitations" (updated by
            // HORO-992): `execute`'s own deletion-time revalidation
            // rebuilds evidence via `executor::build_fresh_evidence`,
            // which does not reuse a detector's `reclaimable_bytes`
            // estimate and always reports it `Unavailable(NotAttempted)`,
            // so even a genuinely `AutoSafe` approval is expected to
            // abort here with `PolicyClassDowngraded` — a pre-existing
            // upstream gap in `executor`, not something this module
            // papers over.
            report.push_error(format!(
                "action {action_id} aborted by revalidation: {reason:?}"
            ));
        }
        ExecutionOutcome::DryRun => {
            // `execute()` never actually produces this variant in
            // today's implementation (only `dry_run()`'s separate return
            // type does) — handled explicitly instead of matched
            // unsafely, per this module's no-panic constraint.
            report.push_error(format!(
                "action {action_id} unexpectedly returned DryRun from execute()"
            ));
        }
    }
}

/// Static, closed mapping from a resource kind to the one pre-registered
/// [`crate::actions::ActionId`] string that cleans it up. Deliberately
/// NOT sourced from `Evidence::native_cleanup` — no detector in this
/// crate populates `NativeCleanup::Available` today (every built-in
/// detector emits `NativeCleanup::Unsupported` unconditionally), so that
/// field cannot be relied on yet. This mapping only reads
/// `ActionRegistry::get`'s existing public API — it does not add or
/// change anything in `crate::actions`.
fn action_id_for_kind(kind: ResourceKind) -> Option<&'static str> {
    match kind {
        ResourceKind::CargoTargetDir => Some("cargo.clean.target_dir"),
        ResourceKind::NodeModules => Some("node.clean.node_modules"),
        ResourceKind::HomebrewCache => Some("homebrew.cleanup.cache"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::SystemTime;

    use crate::detectors::dev_ino_fingerprint;
    use crate::detectors::probe_mtime;
    use crate::evidence::correlate::CorrelationResult;
    use crate::evidence::model::{
        NativeCleanup, Recoverability, ResourceFingerprint, ResourceId, ResourceLocator,
    };
    use crate::evidence::probe::ProbeReason;
    use crate::monitor::fs_stat::FsUsage;
    use crate::monitor::persistence::{PersistenceBackend, PressureEvent};
    use crate::monitor::pressure::PressureState;
    use crate::monitor::ThresholdConfig;

    /// A collector reporting a fully clean, non-active resource on every
    /// call: empty process lists, no git repo, tool not live. Used where
    /// a test wants correlation to fill in cleanly so it can isolate a
    /// different variable (e.g. `reclaimable_bytes`'s missing-ness).
    struct CleanCollector;
    impl EvidenceCollector for CleanCollector {
        fn collect(&self, _id: &ResourceId, _budget: ProbeBudget) -> CorrelationResult {
            CorrelationResult {
                open_by_process: ProbeOutcome::Observed(Vec::new()),
                process_cwd_match: ProbeOutcome::Observed(Vec::new()),
                git_state: ProbeOutcome::Observed(None),
                tool_liveness: ProbeOutcome::Observed(false),
                executable_dependency: ProbeOutcome::Observed(
                    crate::evidence::ExecutableDependencyReport::empty(),
                ),
            }
        }
    }

    /// A collector whose every correlation probe reports `Unavailable` —
    /// simulates a total process/liveness-probe outage (e.g. `lsof`/
    /// `git`/`pgrep` all missing or timing out).
    struct AllProbesUnavailableCollector;
    impl EvidenceCollector for AllProbesUnavailableCollector {
        fn collect(&self, _id: &ResourceId, _budget: ProbeBudget) -> CorrelationResult {
            CorrelationResult {
                open_by_process: ProbeOutcome::Unavailable(ProbeReason::Failed),
                process_cwd_match: ProbeOutcome::Unavailable(ProbeReason::Failed),
                git_state: ProbeOutcome::Unavailable(ProbeReason::Failed),
                tool_liveness: ProbeOutcome::Unavailable(ProbeReason::Failed),
                executable_dependency: ProbeOutcome::Unavailable(ProbeReason::Failed),
            }
        }
    }

    /// Builds an [`Evidence`] that is `Completeness::Complete` and clean
    /// (no active-use signals) for `path`/`kind` as of `collected_at` —
    /// i.e. exactly the shape `policy::classify` maps to `AutoSafe`.
    /// `reclaimable_bytes` is `Observed` here as a hand-built stand-in for
    /// whatever a real detector would report — this fixture exists to
    /// prove `process_candidate`'s AutoSafe-only wiring in isolation, not
    /// to exercise a real detector (see `tests/reclaimable_bytes_reaches_auto_safe.rs`
    /// at the crate root for that proof).
    fn autosafe_evidence(path: PathBuf, kind: ResourceKind, collected_at: SystemTime) -> Evidence {
        Evidence {
            resource: ResourceId::new(kind, ResourceLocator::Path(path.clone())),
            fingerprint: ResourceFingerprint {
                dev_ino: dev_ino_fingerprint(&path),
                mtime: probe_mtime(&path).observed().copied(),
                tool_revision: None,
            },
            detector: crate::detectors::DetectorId("test"),
            logical_bytes: ProbeOutcome::Observed(4096),
            physical_bytes: None,
            reclaimable_bytes: ProbeOutcome::Observed(4096),
            reclaimable_bytes_is_lower_bound: false,
            last_modified: ProbeOutcome::Observed(collected_at),
            last_accessed: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            regenerability: kind.regenerability(),
            recoverability: Recoverability::RegenerableByRebuild,
            native_cleanup: NativeCleanup::Unsupported,
            open_by_process: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            process_cwd_match: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            git_state: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            tool_liveness: ProbeOutcome::Unavailable(ProbeReason::NotAttempted),
            docker_lifecycle: None,
            executable_dependency: ProbeOutcome::Observed(
                crate::evidence::ExecutableDependencyReport::empty(),
            ),
            managed_ownership: None,
            cargo_target_scope: None,
            config_markers: None,
            collected_at,
            sources: Vec::new(),
        }
    }

    /// `process_candidates` delegates each evidence to `process_candidate`
    /// in order — proven here with a single candidate; the "one
    /// candidate's failure doesn't stop the loop" multi-candidate scenario
    /// is its own dedicated test (see `process_candidates_continues_after_one_candidate_aborts`).
    #[test]
    fn process_candidates_delegates_a_single_candidate_to_process_candidate() {
        let dir = make_temp_dir("candidates-single");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        let now = SystemTime::now();

        let mut evidence = autosafe_evidence(target, ResourceKind::CargoTargetDir, now);
        evidence.reclaimable_bytes = ProbeOutcome::Unavailable(ProbeReason::NotAttempted);

        let mut report = EmergencyReport::default();
        process_candidates(
            vec![evidence],
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            u32::MAX,
            Instant::now(),
            Duration::from_secs(30),
            &mut report,
            &dir.join("actions.jsonl"),
        );

        assert_eq!(report.denied_candidates, 1);
        assert_eq!(report.actions_attempted, 0);

        fs::remove_dir_all(&dir).ok();
    }

    /// Candidate iteration reuses `policy::classify` exactly as normal: an
    /// incomplete-evidence candidate (e.g. `reclaimable_bytes` missing —
    /// the shape a detector still reports whenever its own size probe
    /// fails) is correctly denied, never executed.
    #[test]
    fn emergency_never_admits_managed_generations_without_retirement_authority() {
        struct NoProbe;
        impl EvidenceCollector for NoProbe {
            fn collect(&self, _: &ResourceId, _: ProbeBudget) -> CorrelationResult {
                panic!("degraded emergency must refuse managed custody before probing or charging");
            }
        }
        let dir = make_temp_dir("managed-emergency-denial");
        fs::write(dir.join("sentinel"), "preserve").unwrap();
        for kind in [
            ResourceKind::ManagedGenerated,
            ResourceKind::ManagedCargoLibrary,
        ] {
            let mut report = EmergencyReport::default();
            process_candidate(
                autosafe_evidence(dir.clone(), kind, SystemTime::now()),
                &NoProbe,
                &ActionRegistry::builtin(),
                SystemTime::now(),
                &mut report,
                &dir.join("audit.jsonl"),
            );
            assert_eq!(report.denied_candidates, 1);
            assert_eq!(report.actions_attempted, 0);
            assert!(report.errors.is_empty());
            assert_eq!(
                fs::read_to_string(dir.join("sentinel")).unwrap(),
                "preserve"
            );
            assert!(!dir.join("audit.jsonl").exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn process_candidate_denies_incomplete_evidence_without_executing() {
        let dir = make_temp_dir("candidate-denied");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        let now = SystemTime::now();

        let mut evidence = autosafe_evidence(target, ResourceKind::CargoTargetDir, now);
        evidence.reclaimable_bytes = ProbeOutcome::Unavailable(ProbeReason::NotAttempted);

        let mut report = EmergencyReport::default();
        process_candidate(
            evidence,
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            &mut report,
            &dir.join("actions.jsonl"),
        );

        assert_eq!(report.denied_candidates, 1);
        assert_eq!(report.actions_attempted, 0);
        assert_eq!(report.actions_succeeded, 0);

        fs::remove_dir_all(&dir).ok();
    }

    /// Process/liveness-probe-failure fault injection: even a candidate
    /// that is otherwise `Complete` (would reach `AutoSafe`) must be
    /// correctly denied — never silently treated as `AutoSafe` — once
    /// every correlation probe reports `Unavailable`.
    #[test]
    fn process_candidate_denies_when_all_correlation_probes_are_unavailable() {
        let dir = make_temp_dir("candidate-probes-unavailable");
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        let now = SystemTime::now();

        let evidence = autosafe_evidence(target, ResourceKind::CargoTargetDir, now);
        let mut report = EmergencyReport::default();
        process_candidate(
            evidence,
            &AllProbesUnavailableCollector,
            &ActionRegistry::builtin(),
            now,
            &mut report,
            &dir.join("actions.jsonl"),
        );

        assert_eq!(report.denied_candidates, 1);
        assert_eq!(report.actions_attempted, 0);
        assert_eq!(report.actions_succeeded, 0);

        fs::remove_dir_all(&dir).ok();
    }

    /// A genuinely `AutoSafe`-classified candidate IS authorized and
    /// handed to `executor::execute` — reusing policy/executor exactly as
    /// normal, no parallel/looser path. Before HORO-994, `execute()`'s own
    /// deletion-time revalidation rebuilt evidence via
    /// `executor::build_fresh_evidence`, which did not reuse a detector's
    /// `reclaimable_bytes` estimate, so it was lost again at that step and
    /// the fresh classification downgraded to `Ask`, aborting the
    /// execution unconditionally — see this module's own "Known
    /// limitations" (as it read before HORO-994). Post-HORO-994,
    /// `build_fresh_evidence` reproduces the same `reclaimable_bytes`
    /// estimate a detector would, so the fresh classification agrees with
    /// the plan-time one and this genuinely `AutoSafe`, fully-owned,
    /// regenerable `node_modules` fixture is actually deleted for real —
    /// this is the fix working as intended, not a regression.
    #[test]
    fn process_candidate_attempts_autosafe_and_succeeds() {
        let dir = make_temp_dir("candidate-autosafe-succeeds");
        let node_modules = dir.join("node_modules");
        fs::create_dir_all(&node_modules).unwrap();
        fs::write(node_modules.join("pkg.js"), vec![0u8; 64]).unwrap();
        let now = SystemTime::now();

        let evidence = autosafe_evidence(node_modules.clone(), ResourceKind::NodeModules, now);
        let mut report = EmergencyReport::default();
        let audit_log_path = dir.join("actions.jsonl");
        process_candidate(
            evidence,
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            &mut report,
            &audit_log_path,
        );

        assert_eq!(report.actions_attempted, 1);
        assert_eq!(report.actions_succeeded, 1);
        assert_eq!(report.denied_candidates, 0);
        assert!(report.errors.is_empty());
        // The real fixture was actually deleted.
        assert!(!node_modules.exists());

        // HORO-1057 AC: `process_candidate` appends an audit record after
        // the real outcome is known.
        let audit_tail = crate::monitor::read_audit_tail(&audit_log_path, 10);
        assert_eq!(audit_tail.len(), 1, "expected exactly one audit record");
        assert_eq!(audit_tail[0].source, "emergency");
        assert_eq!(audit_tail[0].outcome, "succeeded");
        assert_eq!(audit_tail[0].policy_label, "AUTO_SAFE");

        fs::remove_dir_all(&dir).ok();
    }

    /// HORO-1359: an action mapped to a resource kind is not necessarily
    /// runnable against a resource *of* that kind, and a degraded recovery
    /// must not spend one of its very few attempts finding that out.
    ///
    /// `action_id_for_kind` maps `HomebrewCache` to
    /// `homebrew.cleanup.cache`, whose step carries no scoped path, so
    /// `execute` refused it every time — after `actions_attempted` had
    /// already been charged for it.
    #[test]
    fn process_candidate_does_not_charge_an_attempt_to_an_action_that_cannot_run() {
        let dir = make_temp_dir("candidate-ineligible-action");
        let cache = dir.join("Homebrew");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("download.tar.gz"), vec![0u8; 4096]).unwrap();
        let now = SystemTime::now();

        let mut evidence = autosafe_evidence(cache.clone(), ResourceKind::HomebrewCache, now);
        // A download cache is refetched by `brew`, not rebuilt from local
        // sources. The shared helper's `RegenerableByRebuild` is the wrong
        // claim for this kind and lands the decision in `Ask`, which would
        // rob this test of its precondition.
        evidence.recoverability = Recoverability::RegenerableByTool;

        let mut report = EmergencyReport::default();
        let audit_log_path = dir.join("actions.jsonl");
        process_candidate(
            evidence,
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            &mut report,
            &audit_log_path,
        );

        assert_eq!(
            report.actions_attempted, 0,
            "an action that could never have run must not consume one of the run's attempts"
        );
        assert_eq!(report.actions_succeeded, 0);
        // Two claims in one. `process_candidate` increments this for
        // everything that is not `AutoSafe`, so a zero here is also the
        // fixture-validity check: had the fixture drifted to `Ask`, the zero
        // attempt count above would be the policy class's doing and would say
        // nothing about action eligibility. Asserted this way rather than by
        // calling `classify` directly, because the decision that matters is
        // taken on the *post-correlation* evidence this function builds
        // internally, and re-deriving that here would restate its prelude.
        assert_eq!(
            report.denied_candidates, 0,
            "policy said yes: counting this as a denial would misreport why nothing happened"
        );
        assert_eq!(report.errors.len(), 1, "got {:?}", report.errors);
        let error = &report.errors[0];
        assert!(
            error.contains("homebrew.cleanup.cache") && error.contains("is not eligible for"),
            "the error must name the action and say it was never eligible, got {error:?}"
        );
        assert!(
            error.contains("scoped_path"),
            "the error must carry the executor's own reason, got {error:?}"
        );
        assert!(
            !error.contains("failed"),
            "an ineligible action is not a failed one; they mean different things to a reader: \
             {error:?}"
        );
        // Nothing ran: the fixture is untouched, and no audit record was
        // written because no execution was attempted.
        assert!(cache.join("download.tar.gz").exists());
        assert!(crate::monitor::read_audit_tail(&audit_log_path, 10).is_empty());

        // Positive control: a runnable action IS still attempted, in the same
        // function with the same collector and registry. Without this, a
        // change that refused every candidate would pass the assertions
        // above.
        let node_modules = dir.join("proj/node_modules");
        fs::create_dir_all(&node_modules).unwrap();
        fs::write(node_modules.join("pkg.js"), vec![0u8; 64]).unwrap();
        let runnable = autosafe_evidence(node_modules.clone(), ResourceKind::NodeModules, now);

        let mut ok_report = EmergencyReport::default();
        process_candidate(
            runnable,
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            &mut ok_report,
            &audit_log_path,
        );

        assert_eq!(ok_report.actions_attempted, 1);
        assert_eq!(ok_report.actions_succeeded, 1);
        assert!(ok_report.errors.is_empty(), "{:?}", ok_report.errors);
        assert!(!node_modules.exists());

        fs::remove_dir_all(&dir).ok();
    }

    /// Matches the executor/policy test suites' own helper shape — a
    /// fresh, per-test temp directory, never the developer's real home
    /// directory (see this repo's `CLAUDE.md` testing tooling policy).
    fn make_temp_dir(prefix: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("system clock is after the epoch")
            .as_nanos();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glomeris-emergency-{prefix}-{}-{}-{}",
            std::process::id(),
            nanos,
            n
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn free_self_owned_disposable_state_removes_existing_file_and_reports_bytes() {
        let dir = make_temp_dir("self-state-present");
        let history = dir.join("history.tsv");
        fs::write(&history, vec![0u8; 128]).unwrap();

        let mut report = EmergencyReport::default();
        free_self_owned_disposable_state(
            &history,
            &mut report,
            &dir.join("actions.jsonl"),
            SystemTime::now(),
        );

        assert!(!history.exists());
        assert_eq!(report.actions_attempted, 1);
        assert_eq!(report.actions_succeeded, 1);
        assert_eq!(report.total_bytes_freed, 128);
        assert!(report.errors.is_empty());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn free_self_owned_disposable_state_missing_file_does_not_fabricate_work() {
        let dir = make_temp_dir("self-state-missing");
        let history = dir.join("does-not-exist.tsv");
        let audit_log_path = dir.join("actions.jsonl");

        let mut report = EmergencyReport::default();
        free_self_owned_disposable_state(&history, &mut report, &audit_log_path, SystemTime::now());

        assert_eq!(report, EmergencyReport::default());
        // HORO-1468: and no audit row either. "Nothing to free" must not
        // become "deleted your pressure history" in `actions history`.
        assert!(
            crate::monitor::read_audit_tail(&audit_log_path, 10).is_empty(),
            "a file that was never there must not produce an audit record"
        );

        // Anti-vacuity: the emptiness above must be a product behaviour and
        // not a reader that can never see anything at this path. The same
        // path, with the file present, yields exactly one row.
        fs::write(&history, vec![0u8; 8]).unwrap();
        free_self_owned_disposable_state(&history, &mut report, &audit_log_path, SystemTime::now());
        assert_eq!(
            crate::monitor::read_audit_tail(&audit_log_path, 10).len(),
            1,
            "control invalid: a real deletion is not visible at this audit path either"
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// HORO-1468: the one deletion in the product that no policy gate ever
    /// sees is the one that most needs a record, and the record has to name
    /// the file, the outcome and the bytes — a row that said only "something
    /// happened" would not answer the question the founder asked, which was
    /// what deleted the pressure history.
    ///
    /// Asserts every field rather than a subset: each one is read by a
    /// different consumer (`actions history`'s table, the macOS history
    /// section, and the `source` filter), so a wrong value is invisible to
    /// whichever consumer does not read it.
    #[test]
    fn free_self_owned_disposable_state_audits_the_deletion_it_performed() {
        let dir = make_temp_dir("self-state-audited");
        let history = dir.join("history.tsv");
        fs::write(&history, vec![0u8; 128]).unwrap();
        let audit_log_path = dir.join("actions.jsonl");
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        let mut report = EmergencyReport::default();
        free_self_owned_disposable_state(&history, &mut report, &audit_log_path, now);

        let tail = crate::monitor::read_audit_tail(&audit_log_path, 10);
        assert_eq!(tail.len(), 1, "expected exactly one audit record");
        let record = &tail[0];
        assert_eq!(record.action_id, "glomeris.self_state.free");
        assert_eq!(record.resource_id, history.display().to_string());
        assert_eq!(record.outcome, "succeeded");
        assert_eq!(record.actual_reclaimed_bytes, Some(128));
        assert_eq!(record.source, "emergency");
        assert_eq!(record.abort_reason, None);
        assert_eq!(record.model_rank, None);
        // The timestamp is the run's `now`, not the moment of the append, so
        // this row and the candidate rows of the same run agree.
        assert_eq!(record.timestamp, 1_700_000_000);

        fs::remove_dir_all(&dir).ok();
    }

    /// A failed deletion is recorded too, and recorded as a failure with no
    /// byte count. Both halves matter: dropping the row would make the log
    /// read as though this file were only ever deleted cleanly, and carrying
    /// a byte count would claim space that was never reclaimed — the same
    /// class of fabrication HORO-1467 removed from the pressure history.
    ///
    /// The failure is produced by putting a directory where the file belongs:
    /// `fs::metadata` succeeds (so the early returns are not taken) and
    /// `fs::remove_file` cannot remove it. No permission bits, no `sudo`,
    /// nothing outside the tempdir.
    #[test]
    fn free_self_owned_disposable_state_audits_a_failed_deletion_without_a_byte_count() {
        let dir = make_temp_dir("self-state-undeletable");
        let history = dir.join("history.tsv");
        fs::create_dir_all(&history).unwrap();
        let audit_log_path = dir.join("actions.jsonl");

        let mut report = EmergencyReport::default();
        free_self_owned_disposable_state(&history, &mut report, &audit_log_path, SystemTime::now());

        // Fixture control: the removal really did fail, so the assertions
        // below describe the failure path and not a silent success.
        assert!(
            history.exists(),
            "fixture invalid: the path was removed after all"
        );
        assert_eq!(report.actions_attempted, 1);
        assert_eq!(report.actions_succeeded, 0);
        assert_eq!(report.total_bytes_freed, 0);
        assert_eq!(report.errors.len(), 1);

        let tail = crate::monitor::read_audit_tail(&audit_log_path, 10);
        assert_eq!(tail.len(), 1, "a failed attempt is still an attempt");
        assert_eq!(tail[0].outcome, "failed");
        assert_eq!(
            tail[0].actual_reclaimed_bytes, None,
            "a failed deletion must not claim reclaimed bytes"
        );
        assert_eq!(tail[0].action_id, "glomeris.self_state.free");

        fs::remove_dir_all(&dir).ok();
    }

    /// The label on this row is the one that says policy never judged this,
    /// and it is specifically not any of the four that say it did. Audited
    /// against all four by name: `AUTO_SAFE` would be the worst of them —
    /// it means "evidence shows a tool can recreate this and nothing is
    /// using it", and no evidence was collected for this file at all.
    #[test]
    fn free_self_owned_disposable_state_audit_row_claims_no_policy_judgment() {
        let dir = make_temp_dir("self-state-label");
        let history = dir.join("history.tsv");
        fs::write(&history, vec![0u8; 16]).unwrap();
        let audit_log_path = dir.join("actions.jsonl");

        let mut report = EmergencyReport::default();
        free_self_owned_disposable_state(&history, &mut report, &audit_log_path, SystemTime::now());

        let tail = crate::monitor::read_audit_tail(&audit_log_path, 10);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].policy_label, "NOT_POLICY_GOVERNED");
        for judged in [
            crate::reporting::policy_label::PolicyLabel::AutoSafe,
            crate::reporting::policy_label::PolicyLabel::Ask,
            crate::reporting::policy_label::PolicyLabel::Protected,
            crate::reporting::policy_label::PolicyLabel::UnknownIncomplete,
        ] {
            assert_ne!(
                tail[0].policy_label,
                judged.as_str(),
                "an ungated deletion must not be labelled as though policy cleared it"
            );
        }

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn default_report_has_no_errors_and_is_all_zero() {
        let report = EmergencyReport::default();
        assert_eq!(report.actions_attempted, 0);
        assert_eq!(report.actions_succeeded, 0);
        assert_eq!(report.total_bytes_freed, 0);
        assert_eq!(report.denied_candidates, 0);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn push_error_is_bounded_at_max_errors() {
        let mut report = EmergencyReport::default();
        for i in 0..20 {
            report.push_error(format!("error-{i}"));
        }
        assert_eq!(report.errors.len(), MAX_ERRORS);
    }

    #[test]
    fn display_renders_without_panicking_for_empty_and_populated_reports() {
        let empty = EmergencyReport::default();
        assert!(empty.to_string().contains("errors:            none"));

        let mut populated = EmergencyReport {
            actions_attempted: 2,
            actions_succeeded: 1,
            total_bytes_freed: 4096,
            denied_candidates: 1,
            ..EmergencyReport::default()
        };
        populated.push_error("something non-fatal happened");
        let rendered = populated.to_string();
        assert!(rendered.contains("actions attempted: 2"));
        assert!(rendered.contains("something non-fatal happened"));
    }

    /// Structural proof that this module never references anything
    /// network- or LLM-capable: scans this file's own production source
    /// (everything before this test module starts) for a closed list of
    /// telltale names. No `actions::llm`/HORO-954 code, no HTTP client, no
    /// raw socket type, no async runtime is ever imported or named here —
    /// emergency mode is defined by NOT depending on any of it, even if
    /// such a module exists elsewhere in the crate by the time this lands.
    #[test]
    fn module_never_references_network_or_llm_types() {
        let source = include_str!("mod.rs");
        let production_code = source
            .split("#[cfg(test)]")
            .next()
            .expect("split always yields at least one part");

        let forbidden_needles = [
            "reqwest",
            "hyper::",
            "TcpStream",
            "TcpListener",
            "UdpSocket",
            "tokio::net",
            "::llm",
            "llm::",
        ];
        for needle in forbidden_needles {
            assert!(
                !production_code.contains(needle),
                "emergency module's production code must never reference {needle}"
            );
        }
    }

    /// Partial-cleanup-continues: one candidate's `execute()` outcome
    /// (here, a genuine `ResourceIdentityChanged` revalidation abort —
    /// candidate `b`'s directory vanishes between detection and
    /// `process_candidates` running, a real TOCTOU-shaped scenario, not
    /// the pre-HORO-994 `reclaimable_bytes` gap) never stops the loop
    /// from reaching the next candidate — both are attempted, both are
    /// individually reported, the run as a whole still completes.
    #[test]
    fn process_candidates_continues_after_one_candidate_aborts() {
        let dir = make_temp_dir("candidates-partial-continue");
        let node_modules_a = dir.join("a").join("node_modules");
        let node_modules_b = dir.join("b").join("node_modules");
        fs::create_dir_all(&node_modules_a).unwrap();
        fs::create_dir_all(&node_modules_b).unwrap();
        let now = SystemTime::now();

        let evidence_a = autosafe_evidence(node_modules_a.clone(), ResourceKind::NodeModules, now);
        let evidence_b = autosafe_evidence(node_modules_b.clone(), ResourceKind::NodeModules, now);
        // Candidate b's resource vanishes after detection, before this
        // loop revalidates it — `execute()`'s fingerprint check must
        // catch this and abort, never treat a stale fingerprint as still
        // valid.
        fs::remove_dir_all(&node_modules_b).unwrap();

        let audit_log_path = dir.join("actions.jsonl");
        let mut report = EmergencyReport::default();
        process_candidates(
            vec![evidence_a, evidence_b],
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            u32::MAX,
            Instant::now(),
            Duration::from_secs(30),
            &mut report,
            &audit_log_path,
        );

        // Both candidates were reached and individually attempted/
        // reported — b's abort did not short-circuit the loop, and a's
        // genuinely AutoSafe fixture was actually deleted.
        assert_eq!(report.actions_attempted, 2);
        assert_eq!(report.actions_succeeded, 1);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("aborted by revalidation"));
        assert!(!node_modules_a.exists());

        // HORO-1057 AC: the `emergency` real-execution path appends one
        // audit record per attempted candidate, both the succeeded one
        // and the aborted one.
        let audit_tail = crate::monitor::read_audit_tail(&audit_log_path, 10);
        assert_eq!(
            audit_tail.len(),
            2,
            "expected one audit record per attempted candidate"
        );
        assert!(audit_tail.iter().all(|r| r.source == "emergency"));
        assert_eq!(
            audit_tail
                .iter()
                .filter(|r| r.outcome == "succeeded")
                .count(),
            1
        );
        assert_eq!(
            audit_tail
                .iter()
                .filter(|r| r.outcome == "aborted_by_revalidation")
                .count(),
            1
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// HORO-1057 AC, proven literally: an audit-write failure never
    /// changes `process_candidate`'s own outcome bookkeeping. `audit_log_path`
    /// is pointed at a path whose PARENT already exists as a plain file
    /// (not a directory) — `append_audit_record`'s own
    /// `create_dir_all(parent)` step is guaranteed to fail against that,
    /// deterministically simulating an unwritable audit destination.
    #[test]
    fn audit_write_failure_does_not_change_process_candidate_outcome() {
        let dir = make_temp_dir("audit-write-failure");
        let node_modules = dir.join("node_modules");
        fs::create_dir_all(&node_modules).unwrap();
        let now = SystemTime::now();
        let evidence = autosafe_evidence(node_modules.clone(), ResourceKind::NodeModules, now);

        let unwritable_parent = dir.join("not-a-directory");
        fs::write(&unwritable_parent, b"blocking file").unwrap();
        let audit_log_path = unwritable_parent.join("actions.jsonl");

        let mut report = EmergencyReport::default();
        process_candidates(
            vec![evidence],
            &CleanCollector,
            &ActionRegistry::builtin(),
            now,
            u32::MAX,
            Instant::now(),
            Duration::from_secs(30),
            &mut report,
            &audit_log_path,
        );

        assert_eq!(
            report.actions_succeeded, 1,
            "the real execution outcome must be completely unaffected by the audit-write failure"
        );
        assert!(
            !node_modules.exists(),
            "the real fixture must still actually be deleted"
        );
        // Confirm the audit write genuinely did fail, rather than this
        // test accidentally not exercising the failure path at all.
        assert!(!audit_log_path.exists());

        fs::remove_dir_all(&dir).ok();
    }

    /// End-to-end happy path: the run completes, step 1's fixture is
    /// freed and counted, and — since HORO-1467 — nothing is written back
    /// to the pressure history.
    ///
    /// This replaces two fault-injection tests removed along with the write
    /// they injected into. Both drove a local `PersistenceBackend` fake
    /// (not to be confused with
    /// [`crate::monitor::persistence::AlwaysFailingPersistence`], which is
    /// shared, still used by `monitor::poller`'s tests, and untouched
    /// here). Their real subject was "a
    /// failure in this module's best-effort tail must not stop the run or
    /// lose step 1's reclamation". There is no longer a tail that can
    /// report a failure: the only remaining best-effort call,
    /// `append_emergency_audit_record`, discards its `Result` outright, so
    /// that contract now holds by construction. What is still worth
    /// asserting is what this test asserts — the run's own bookkeeping,
    /// and the absence of a record.
    ///
    /// Uses an empty `DetectorRegistry` — never `builtin()` —
    /// deliberately. `builtin()`'s Homebrew/Docker detectors shell out to
    /// whatever `brew`/`docker` the *real host machine* actually has,
    /// ignoring `DiscoveryContext::home_dir` entirely (see
    /// `DetectorRegistry::from_detectors`'s own doc comment). Post-HORO-994
    /// a genuinely `AutoSafe` real-machine Homebrew cache candidate is no
    /// longer masked by the revalidation abort this module's tests used to
    /// rely on — `process_candidate` would actually authorize and execute
    /// `brew cleanup -s` against the developer's real cache. This test must
    /// only ever mutate its own tempdir fixtures. With detection scoped to
    /// zero detectors the only action in this run is freeing the tempdir
    /// `self_state` fixture, so the assertions below are deterministic
    /// rather than "tolerate zero-or-more" hedges.
    #[test]
    fn run_emergency_frees_self_state_and_writes_no_history_record() {
        let dir = make_temp_dir("run-happy-path");
        let self_state = dir.join("history.tsv");
        fs::write(&self_state, vec![0u8; 32]).unwrap();
        let home_dir = dir.join("home");
        fs::create_dir_all(&home_dir).unwrap();

        let ctx = DiscoveryContext::new(home_dir);
        let registry = DetectorRegistry::from_detectors(vec![]);
        let actions = ActionRegistry::builtin();

        let report = run_emergency(
            &CleanCollector,
            &registry,
            &actions,
            &ctx,
            &self_state,
            10,
            Duration::from_secs(10),
            &dir.join("actions.jsonl"),
        );

        assert_eq!(report.actions_succeeded, 1);
        assert_eq!(report.total_bytes_freed, 32);
        assert!(
            report.errors.is_empty(),
            "expected no errors with an empty detector registry, got {:?}",
            report.errors
        );
        assert!(
            !self_state.exists(),
            "step 1 removes the self-state fixture and nothing recreates it"
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// A detector whose probe FAILED. Reports no candidates, so the only
    /// difference between this and an empty registry is the one HORO-1484 is
    /// about: whether the run knows it searched incompletely.
    struct FailingDetector;

    impl crate::detectors::Detector for FailingDetector {
        fn id(&self) -> crate::detectors::DetectorId {
            crate::detectors::DetectorId("failing_test_detector")
        }

        fn resource_kinds(&self) -> &'static [crate::evidence::ResourceKind] {
            &[]
        }

        fn discover(&self, _ctx: &DiscoveryContext) -> DetectorStatus {
            DetectorStatus::Failed("probe did not answer".to_string())
        }
    }

    /// HORO-1484: a failed detector is named, attributed, and printed — not
    /// folded into the bounded advisory `errors` list where a run with eight
    /// unrelated non-fatal errors could drop it.
    ///
    /// The fixture is identical to
    /// `run_emergency_frees_self_state_and_writes_no_history_record` above
    /// except for the one failing detector, and that test asserts
    /// `errors.is_empty()`, so the two together pin both directions.
    #[test]
    fn run_emergency_names_a_failed_detector_in_its_own_field() {
        let dir = make_temp_dir("run-failed-detector");
        let self_state = dir.join("history.tsv");
        fs::write(&self_state, vec![0u8; 32]).unwrap();
        let home_dir = dir.join("home");
        fs::create_dir_all(&home_dir).unwrap();

        let ctx = DiscoveryContext::new(home_dir);
        let registry = DetectorRegistry::from_detectors(vec![Box::new(FailingDetector)]);
        let actions = ActionRegistry::builtin();

        let report = run_emergency(
            &CleanCollector,
            &registry,
            &actions,
            &ctx,
            &self_state,
            10,
            Duration::from_secs(10),
            &dir.join("actions.jsonl"),
        );

        assert_eq!(
            report.detector_failures,
            vec!["failing_test_detector: probe did not answer".to_string()],
            "the failure must carry the detector's id, not just its message"
        );
        assert!(
            report.errors.is_empty(),
            "a failed detector belongs in `detector_failures`, not in the bounded \
             advisory `errors` list; got {:?}",
            report.errors
        );

        // The run found no candidates, so every count below the header is
        // zero apart from step 1's own self-state deletion. Without the
        // caveat line that is indistinguishable from "there was nothing to
        // reclaim", which is the defect.
        let rendered = report.to_string();
        assert!(
            rendered.contains("discovery incomplete: 1 detector(s) failed"),
            "the printed report must state that discovery was incomplete; got:\n{rendered}"
        );
        assert!(
            rendered.contains("not a complete account of what could be reclaimed"),
            "the printed report must withdraw the completeness of its own counts; \
             got:\n{rendered}"
        );
        assert!(
            rendered.contains("failing_test_detector: probe did not answer"),
            "the printed report must name the detector and its reason; got:\n{rendered}"
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// The `ToolAbsent` half: a tool that is not installed is normal,
    /// expected state, and must not make a complete run look incomplete.
    #[test]
    fn run_emergency_does_not_call_an_absent_tool_a_failure() {
        struct AbsentToolDetector;

        impl crate::detectors::Detector for AbsentToolDetector {
            fn id(&self) -> crate::detectors::DetectorId {
                crate::detectors::DetectorId("absent_tool_test_detector")
            }

            fn resource_kinds(&self) -> &'static [crate::evidence::ResourceKind] {
                &[]
            }

            fn discover(&self, _ctx: &DiscoveryContext) -> DetectorStatus {
                DetectorStatus::ToolAbsent
            }
        }

        let dir = make_temp_dir("run-absent-tool");
        let self_state = dir.join("history.tsv");
        fs::write(&self_state, vec![0u8; 32]).unwrap();
        let home_dir = dir.join("home");
        fs::create_dir_all(&home_dir).unwrap();

        let report = run_emergency(
            &CleanCollector,
            &DetectorRegistry::from_detectors(vec![Box::new(AbsentToolDetector)]),
            &ActionRegistry::builtin(),
            &DiscoveryContext::new(home_dir),
            &self_state,
            10,
            Duration::from_secs(10),
            &dir.join("actions.jsonl"),
        );

        assert!(
            report.detector_failures.is_empty(),
            "an absent tool is not a failed probe; got {:?}",
            report.detector_failures
        );
        let rendered = report.to_string();
        assert!(
            !rendered.contains("discovery incomplete"),
            "a run in which every detector answered must not qualify itself; \
             got:\n{rendered}"
        );

        fs::remove_dir_all(&dir).ok();
    }

    /// HORO-1468 end to end: step 1's record reaches the audit log the *run*
    /// was given, not some path assembled inside the unit under test. This is
    /// the wiring the unit tests above cannot see — before the fix,
    /// `free_self_owned_disposable_state` was the one step `run_emergency`
    /// called without handing it the audit log at all.
    ///
    /// Empty `DetectorRegistry`, never `builtin()`, for the reason given at
    /// length on the test above: `builtin()`'s detectors run against the real
    /// host machine's Homebrew/Docker state. With zero detectors the only
    /// action in the run is the tempdir `self_state` fixture, so "exactly one
    /// record, and it is step 1's" is deterministic.
    #[test]
    fn run_emergency_audits_the_self_state_deletion_it_performed() {
        let dir = make_temp_dir("run-audits-self-state");
        let self_state = dir.join("history.tsv");
        fs::write(&self_state, vec![0u8; 64]).unwrap();
        let home_dir = dir.join("home");
        fs::create_dir_all(&home_dir).unwrap();
        let audit_log_path = dir.join("actions.jsonl");

        let report = run_emergency(
            &CleanCollector,
            &DetectorRegistry::from_detectors(vec![]),
            &ActionRegistry::builtin(),
            &DiscoveryContext::new(home_dir),
            &self_state,
            10,
            Duration::from_secs(10),
            &audit_log_path,
        );

        assert_eq!(report.actions_succeeded, 1);

        let tail = crate::monitor::read_audit_tail(&audit_log_path, 10);
        assert_eq!(
            tail.len(),
            1,
            "the run's only action must appear in the run's own audit log"
        );
        assert_eq!(tail[0].action_id, "glomeris.self_state.free");
        assert_eq!(tail[0].resource_id, self_state.display().to_string());
        assert_eq!(tail[0].outcome, "succeeded");
        assert_eq!(tail[0].actual_reclaimed_bytes, Some(64));
        assert_eq!(tail[0].policy_label, "NOT_POLICY_GOVERNED");

        fs::remove_dir_all(&dir).ok();
    }

    /// HORO-1467: emergency mode must not write a pressure row asserting a
    /// state the filesystem is not in.
    ///
    /// The fixture reproduces the live DogFood reading exactly — 79.58%
    /// used with 94.0 GB free — which the shipped default thresholds
    /// classify as `Warn`. Emergency needs 97.0% used or 3 GiB free. The
    /// pre-fix code wrote `EMERGENCY -> EMERGENCY` while attaching those
    /// real figures, so the row contradicted its own measurements.
    ///
    /// Reads back the same path it passes as `self_state_path`, because in
    /// production that path and the pressure history are one file (see
    /// `main.rs`), and the two being one file is what made the defect
    /// visible to the founder.
    #[test]
    fn emergency_records_no_pressure_row_asserting_a_state_the_disk_is_not_in() {
        // A 460.4 GB volume with 94.0 GB free.
        const TOTAL_BYTES: u64 = 494_384_795_648;
        const FREE_BYTES: u64 = 100_936_183_808;
        let usage = FsUsage::new(TOTAL_BYTES, FREE_BYTES);

        // Fixture control: judged by the same thresholds the polling loop
        // uses, so an `EMERGENCY` row built from these readings is false
        // rather than merely an unlucky sample.
        assert_eq!(
            ThresholdConfig::default().classify(usage.used_percent(), usage.free_bytes),
            PressureState::Warn,
            "fixture invalid: these readings must not classify as EMERGENCY"
        );

        let dir = make_temp_dir("no-false-pressure-row");
        let self_state = dir.join("history.tsv");
        let home_dir = dir.join("home");
        fs::create_dir_all(&home_dir).unwrap();

        let ctx = DiscoveryContext::new(home_dir);
        // Empty registry, never `builtin()`, for the same reason as the
        // tests above — see their doc comments.
        let registry = DetectorRegistry::from_detectors(vec![]);
        let actions = ActionRegistry::builtin();

        run_emergency(
            &CleanCollector,
            &registry,
            &actions,
            &ctx,
            &self_state,
            10,
            Duration::from_secs(10),
            &dir.join("actions.jsonl"),
        );

        let recorded = fs::read_to_string(&self_state).unwrap_or_default();
        assert!(
            !recorded.contains("EMERGENCY"),
            "emergency mode recorded a pressure row claiming EMERGENCY on a \
             disk the same thresholds classify as WARN: {recorded:?}"
        );

        // Anti-vacuity: the assertion above must be capable of failing. A
        // genuine EMERGENCY row, written through the same backend type to a
        // sibling path, is caught by the identical predicate — so an empty
        // or absent file above is the product's behaviour and not a
        // matcher that can never see anything.
        let control_path = dir.join("control-history.tsv");
        crate::monitor::persistence::FilePersistence::new(&control_path)
            .record(&PressureEvent {
                unix_time_secs: 1,
                from: PressureState::Critical,
                to: PressureState::Emergency,
                used_percent: 98.0,
                free_bytes: 1,
            })
            .expect("control write must succeed");
        let control = fs::read_to_string(&control_path).unwrap();
        assert!(
            control.contains("EMERGENCY"),
            "control invalid: the predicate cannot see a real EMERGENCY row: {control:?}"
        );

        fs::remove_dir_all(&dir).ok();
    }
}
