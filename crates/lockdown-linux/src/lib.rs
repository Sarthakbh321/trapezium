//! Linux worker lockdown: parent-death signal, rlimits, `no_new_privs`, Landlock (best effort) and a
//! seccomp-bpf syscall allowlist. It needs no privileges and works under Docker's default seccomp
//! profile. See ADR 0003.
//!
//! Called once, after the engine has started (V8 has created its threads) and before any guest code
//! runs. Every step is irreversible. On other platforms this crate is empty.

#![cfg(target_os = "linux")]

mod syscalls;

use std::collections::BTreeMap;

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, RestrictSelfAttr, Ruleset,
    RulesetAttr, RulesetStatus, Scope,
};
use rustix::process::{
    Resource, Rlimit, Signal, getppid, set_parent_process_death_signal, setrlimit,
};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule, TargetArch,
};
use trapezium_ipc::LockdownReport;

pub use syscalls::{ALLOWED, FAIL, FAIL_LAST, PRCTL_IGNORED};

/// The newest Landlock ABI we know how to use. Older kernels get the best they support.
const LANDLOCK_ABI: ABI = ABI::V6;

/// Apply the lockdown to the calling process (all threads). Irreversible. `memory_mb` is the
/// sandbox's memory limit (0 = none); see [`data_limit`].
///
/// Never panics: each failed step is reported as `false` in the returned report, and the host
/// refuses to run guest code if the report doesn't meet `isolation.minimum`.
#[must_use]
pub fn apply(memory_mb: u64) -> LockdownReport {
    let parent_death = parent_death();
    let rlimits = rlimits(memory_mb);
    let nnp = rustix::thread::set_no_new_privs(true).is_ok();
    let landlock = landlock();
    // The syscall filter goes last: the steps above need syscalls it denies.
    let syscall_filter = nnp && seccomp().is_ok();
    LockdownReport {
        platform: "linux".into(),
        no_new_privs: nnp,
        syscall_filter,
        landlock: landlock.into(),
        rlimits,
        parent_death,
        ..Default::default()
    }
}

/// Die with the parent. If the parent is already gone (we were re-parented), exit now.
fn parent_death() -> bool {
    let before = getppid();
    if set_parent_process_death_signal(Some(Signal::KILL)).is_err() {
        return false;
    }
    if getppid() != before {
        std::process::exit(1);
    }
    true
}

/// The data-segment limit (`RLIMIT_DATA`, bytes) for a sandbox limited to `memory_mb`: twice the
/// limit plus 1 GiB. It counts writable private memory as it's mapped, not as it's touched, and
/// thread stacks and allocator reservations count too, hence the headroom. The host enforces
/// `memory_mb` itself (resident memory, sampled during each run); this is the backstop that stops
/// a burst between samples, and it makes a runaway allocation fail inside the guest (`RangeError`,
/// Python's `MemoryError`) instead of growing.
#[must_use]
pub fn data_limit(memory_mb: u64) -> u64 {
    memory_mb
        .saturating_mul(2)
        .saturating_add(1024)
        .saturating_mul(1 << 20)
}

/// No core dumps (they'd write guest memory to disk), no file writes, few descriptors, and (with a
/// memory limit) a bounded data segment.
fn rlimits(memory_mb: u64) -> bool {
    let zero = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    let fds = Rlimit {
        current: Some(64),
        maximum: Some(64),
    };
    let data = memory_mb == 0 || {
        let limit = data_limit(memory_mb);
        setrlimit(
            Resource::Data,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )
        .is_ok()
    };
    setrlimit(Resource::Core, zero).is_ok()
        && setrlimit(Resource::Fsize, zero).is_ok()
        && setrlimit(Resource::Nofile, fds).is_ok()
        && data
}

/// Deny all filesystem and network access, abstract unix sockets and signals to other processes.
/// No rules are added, so nothing is allowed.
fn landlock() -> &'static str {
    let status = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(LANDLOCK_ABI))
        .and_then(|r| r.handle_access(AccessNet::from_all(LANDLOCK_ABI)))
        .and_then(|r| r.scope(Scope::from_all(LANDLOCK_ABI)))
        .and_then(|r| r.create())
        // Cover V8's existing threads too (ABI v8+). Older kernels restrict only this thread; the
        // seccomp filter below still covers every thread.
        .and_then(|r| r.all_threads(true))
        .and_then(|r| r.restrict_self());
    match status {
        Ok(s) => match s.ruleset {
            RulesetStatus::FullyEnforced => "full",
            RulesetStatus::PartiallyEnforced => "partial",
            RulesetStatus::NotEnforced => "unsupported",
        },
        Err(_) => "unsupported",
    }
}

fn target_arch() -> Option<TargetArch> {
    match std::env::consts::ARCH {
        "x86_64" => Some(TargetArch::x86_64),
        "aarch64" => Some(TargetArch::aarch64),
        "riscv64" => Some(TargetArch::riscv64),
        _ => None,
    }
}

/// Build the allowlist filter: [`ALLOWED`], [`FAIL`] and [`FAIL_LAST`] syscalls pass this filter, anything else
/// kills the process.
///
/// # Errors
///
/// If the architecture isn't supported or the filter can't be compiled.
pub fn allowlist_filter() -> Result<BpfProgram, String> {
    let arch = target_arch().ok_or("unsupported architecture")?;
    let rules: BTreeMap<i64, Vec<SeccompRule>> = ALLOWED
        .iter()
        .copied()
        .chain(FAIL.iter().chain(FAIL_LAST).map(|&(nr, _)| nr))
        .map(|nr| (nr, Vec::new()))
        .collect();
    SeccompFilter::new(
        rules,
        SeccompAction::KillProcess,
        SeccompAction::Allow,
        arch,
    )
    .and_then(TryInto::try_into)
    .map_err(|e| e.to_string())
}

/// Matches `prctl` calls whose option is (`Eq`) or isn't (`Ne`) [`PRCTL_IGNORED`].
fn prctl_option(op: SeccompCmpOp) -> Result<SeccompRule, String> {
    let option = u64::try_from(PRCTL_IGNORED).map_err(|e| e.to_string())?;
    // The kernel reads the option as an `int`, so the argument's upper half doesn't count.
    SeccompCondition::new(0, SeccompCmpArgLen::Dword, op, option)
        .and_then(|condition| SeccompRule::new(vec![condition]))
        .map_err(|e| e.to_string())
}

/// `prctl` with [`PRCTL_IGNORED`] returns 0 and doesn't run: an "error" of 0 is success.
fn ignore_filter() -> Result<BpfProgram, String> {
    let arch = target_arch().ok_or("unsupported architecture")?;
    let rules = BTreeMap::from([(libc::SYS_prctl, vec![prctl_option(SeccompCmpOp::Eq)?])]);
    SeccompFilter::new(rules, SeccompAction::Allow, SeccompAction::Errno(0), arch)
        .and_then(TryInto::try_into)
        .map_err(|e| e.to_string())
}

/// One filter per errno in `list`: matching syscalls fail with it, everything else passes.
fn fail_filters(list: &[(i64, i32)]) -> Result<Vec<BpfProgram>, String> {
    let arch = target_arch().ok_or("unsupported architecture")?;
    let mut by_errno: BTreeMap<i32, BTreeMap<i64, Vec<SeccompRule>>> = BTreeMap::new();
    for &(nr, errno) in list {
        let rules = if nr == libc::SYS_prctl {
            vec![prctl_option(SeccompCmpOp::Ne)?]
        } else {
            Vec::new()
        };
        by_errno.entry(errno).or_default().insert(nr, rules);
    }
    by_errno
        .into_iter()
        .map(|(errno, rules)| {
            let errno = u32::try_from(errno).map_err(|e| e.to_string())?;
            SeccompFilter::new(
                rules,
                SeccompAction::Allow,
                SeccompAction::Errno(errno),
                arch,
            )
            .and_then(TryInto::try_into)
            .map_err(|e| e.to_string())
        })
        .collect()
}

fn seccomp() -> Result<(), String> {
    let fail = fail_filters(FAIL)?;
    let allow = allowlist_filter()?;
    let ignore = ignore_filter()?;
    let last = fail_filters(FAIL_LAST)?;
    // Stacked filters: the strictest result wins, so FAIL syscalls get their errno (stricter than
    // the allowlist's "allow") and everything unlisted is killed (stricter than any errno).
    // Installing a filter calls `prctl` and `seccomp`, so the filter that fails them goes on last.
    for filter in fail.iter().chain([&allow, &ignore]).chain(&last) {
        seccompiler::apply_filter_all_threads(filter).map_err(|e| e.to_string())?;
    }
    Ok(())
}
