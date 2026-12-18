//! Readable names for the listing commands, demangled in process.
//!
//! Swift names (`_$s…`, `$s…`) go through the in-tree Swift demangler and
//! Itanium C++ names (`_Z…`, `__Z…`) through the in-tree Itanium one. Every
//! other name stays as it is. A name longer than `MAX_RENDER_NAME_BYTES` is
//! not parsed and stays as it is. Nothing here fails.
//!
//! C++ names are made readable within a budget for the whole command, so
//! that many names with long readable forms cannot make a build or a listing
//! spend more than a stated amount ([`NameBudget`]). The navigation index
//! stores the readable form of C++ names only ([`IndexNames`]); a Swift name
//! is made readable when it is shown.

use damsel_project::nav::{self, MAX_RENDER_NAME_BYTES, NameDisplay};
use damsel_recon_catalog::itanium::{self, DEFAULT_LIMITS};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The budget for the C++ names of one index build or one listing command:
/// a base, plus an allowance for every C++ name offered so far, for the
/// steps spent and for the readable bytes made. The allowance grows with the
/// number of names, so a short file of huge names cannot use it up for a
/// large binary, and a large binary of real names stays far below it.
///
/// Measured on the largest C++ libraries of the host (a system LLVM library
/// of 49,626 names has 3,591,504 steps and 6,299,393 readable bytes in all,
/// 72 steps and 127 bytes a name on average, 1,588 steps and 4,054 bytes at
/// most): the allowance is 14 times the mean steps and 12 times the mean
/// bytes, and more than 8 times the largest total. One name adds at most
/// 16,384 steps and 16,384 bytes, so the base covers 64 such names.
pub(crate) const BUDGET_BASE_STEPS: u64 = 1_048_576;
pub(crate) const BUDGET_STEPS_PER_NAME: u64 = 1_024;
pub(crate) const BUDGET_BASE_BYTES: u64 = 1_048_576;
pub(crate) const BUDGET_BYTES_PER_NAME: u64 = 1_536;

/// What a command says once on stderr when a budget was reached.
const BUDGET_NOTE: &str =
    "note: some names are shown raw because the name budget for this project was reached";

/// The stored readable form of a C++ name the budget left raw. It is empty,
/// so it is not the form of any name, and a name with no form stays `NULL`.
/// An index built before the stop marker stored such a name as `NULL`. The
/// `stop-marker` token of [`index_id`] names this form: change them together.
const STOPPED_FORM: &str = "";

fn note_budget_reached() {
    static NOTED: AtomicBool = AtomicBool::new(false);
    if !NOTED.swap(true, Ordering::Relaxed) {
        eprintln!("{BUDGET_NOTE}");
    }
}

#[derive(Default)]
struct Spent {
    names: u64,
    steps: u64,
    bytes: u64,
    reached: bool,
}

/// The work spent on the C++ names of one build or one command.
///
/// Safe to share between threads. The result is the same for the same names
/// in the same order, which is the order of a build.
pub(crate) struct NameBudget {
    spent: Mutex<Spent>,
}

impl NameBudget {
    pub(crate) const fn new() -> Self {
        Self {
            spent: Mutex::new(Spent {
                names: 0,
                steps: 0,
                bytes: 0,
                reached: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Spent> {
        self.spent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True once the budget was reached: every later name has no form.
    pub(crate) fn reached(&self) -> bool {
        self.lock().reached
    }

    /// The readable text of a C++ name within the per-name bounds and this
    /// budget, or `None` past the budget or when the name has none. Counts
    /// the name, the steps it took and the bytes of its text; the budget is
    /// reached when what is spent so far is over the base plus the allowance
    /// for the names offered so far, this one included.
    pub(crate) fn cpp(&self, name: &str) -> Option<String> {
        {
            let mut spent = self.lock();
            spent.names += 1;
            if spent.reached {
                return None;
            }
            let names = spent.names;
            if spent.steps > BUDGET_BASE_STEPS + BUDGET_STEPS_PER_NAME * names
                || spent.bytes > BUDGET_BASE_BYTES + BUDGET_BYTES_PER_NAME * names
            {
                spent.reached = true;
                drop(spent);
                note_budget_reached();
                return None;
            }
        }
        let (result, usage) = itanium::demangle_with_usage(name, &DEFAULT_LIMITS);
        let text = result.ok();
        // The bytes counted are those of the text, not `Usage::output_bytes`,
        // which counts erased bytes too.
        let made = text
            .as_deref()
            .filter(|text| *text != name)
            .map_or(0, str::len);
        let mut spent = self.lock();
        spent.steps += u64::from(usage.steps);
        spent.bytes += made as u64;
        text
    }
}

/// The budget of the listings of one command.
static LISTING: NameBudget = NameBudget::new();

/// C++ names a listing made readable in this process, for a debug build's
/// test hook.
static LISTING_RENDERS: AtomicU64 = AtomicU64::new(0);

/// In a debug build with `DAMSEL_DEBUG_COUNT_RENDERS` set: one line on
/// stderr with the number of C++ names this command made readable one by
/// one. A test hook; a release build has none.
pub(crate) fn report_listing_renders() {
    #[cfg(debug_assertions)]
    if std::env::var_os("DAMSEL_DEBUG_COUNT_RENDERS").is_some() {
        eprintln!("cpp-renders: {}", LISTING_RENDERS.load(Ordering::Relaxed));
    }
}

/// The id of the renderer of the index: the scheme, its version, every bound
/// and budget constant and the stop marker, so that a change to any of them
/// is a new id and the next command that builds an index builds it again.
/// The token for the stop marker is written out in the format string below;
/// change it together with [`STOPPED_FORM`]. The last token names the index
/// of Swift names that `search` reads (`Nav::swift_names`): an index built
/// before it has none, and is built again by the next command that builds
/// one, `search` among them.
pub(crate) fn index_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        format!(
            "cpp-readable;scheme=itanium;version={};steps={};depth={};output={};input={};\
             budget-base-steps={BUDGET_BASE_STEPS};budget-steps-per-name={BUDGET_STEPS_PER_NAME};\
             budget-base-bytes={BUDGET_BASE_BYTES};budget-bytes-per-name={BUDGET_BYTES_PER_NAME};\
             stop-marker=empty-text;layout=swift-name-lookup",
            itanium::VERSION,
            DEFAULT_LIMITS.steps,
            DEFAULT_LIMITS.depth,
            DEFAULT_LIMITS.output_bytes,
            MAX_RENDER_NAME_BYTES,
        )
    })
}

/// The renderer of one index build: C++ names only, within one budget. A
/// Swift name, a name over the length cap and any other name give `None`.
pub(crate) struct IndexNames {
    budget: NameBudget,
}

impl IndexNames {
    pub(crate) const fn new() -> Self {
        Self {
            budget: NameBudget::new(),
        }
    }

    /// The stored form of a C++ name: its readable text, the stop marker when
    /// the budget left it raw, or `None` when it has no readable form.
    pub(crate) fn render(&self, name: &str) -> Option<String> {
        if name.len() > MAX_RENDER_NAME_BYTES || !is_cpp(name) {
            return None;
        }
        match self.budget.cpp(name) {
            Some(text) => (text != name).then_some(text),
            None if self.budget.reached() => Some(STOPPED_FORM.to_string()),
            None => None,
        }
    }
}

/// Runs `f` with the display of a fresh [`IndexNames`]: one build's budget.
pub(crate) fn with_index_names<R>(f: impl FnOnce(&NameDisplay<'_>) -> R) -> R {
    let names = IndexNames::new();
    let render = |name: &str| names.render(name);
    f(&NameDisplay {
        id: index_id(),
        render: &render,
    })
}

/// The readable form of one name for an annotation patch of the index: a
/// fresh [`IndexNames`] budget for that name alone.
fn render_for_patch(name: &str) -> Option<String> {
    IndexNames::new().render(name)
}

/// Lets every annotation change of this process keep an index with the
/// CLI's readable names in step ([`nav::set_patch_display`]).
pub(crate) fn register_patch_display() {
    nav::set_patch_display(nav::PatchDisplay {
        id: index_id(),
        render: render_for_patch,
    });
}

/// Lets every reader of this process that builds the index
/// ([`nav::open_for_reader`]) build it with the CLI's readable names, so
/// that the CLI does not build it again.
pub(crate) fn register_reader_open() {
    nav::set_reader_open(open_index_for_reader);
}

/// [`open_index_within`] with the wait of the CLI's commands
/// ([`super::listing_source::index_wait`]) in place of the library's.
fn open_index_for_reader(
    store: &damsel_project::StoreHandle,
    _library_wait: std::time::Duration,
) -> StoreResult<Result<nav::Nav, nav::NotReady>> {
    let wait = super::listing_source::index_wait()
        .map_err(damsel_project::StoreError::IndexNotReady)?;
    open_index_within(store, wait)
}

type StoreResult<T> = Result<T, damsel_project::StoreError>;

/// [`nav::open_with`] for the index of the CLI: builds it, with readable C++
/// names, when it is missing, stale or built by another renderer.
pub(crate) fn open_index(
    store: &damsel_project::StoreHandle,
) -> StoreResult<(nav::Nav, nav::NavStatus)> {
    with_index_names(|display| nav::open_with(store, display))
}

/// [`nav::open_within_with`] for the index of the CLI.
pub(crate) fn open_index_within(
    store: &damsel_project::StoreHandle,
    budget: std::time::Duration,
) -> StoreResult<Result<nav::Nav, nav::NotReady>> {
    with_index_names(|display| nav::open_within_with(store, budget, display))
}

/// [`nav::rebuild_with`] for the index of the CLI.
pub(crate) fn rebuild_index(store: &damsel_project::StoreHandle) -> StoreResult<nav::Nav> {
    with_index_names(|display| nav::rebuild_with(store, display))
}

/// The text to show for a name whose index row says `stored`: the stored
/// readable C++ form; for a Swift name, which the index does not store, the
/// form made now; else the name. The stop marker shows the name raw and says
/// on every read that the budget left it so.
pub(crate) fn display_from_index(name: &str, stored: Option<String>) -> String {
    match stored {
        Some(text) if text == STOPPED_FORM => {
            note_budget_reached();
            name.to_string()
        }
        Some(text) => text,
        None if is_swift(name) => display_name(name),
        None => name.to_string(),
    }
}

/// The readable form of each name: the demangled text when the demangler
/// reads it, else the name itself; `None` for a row without a name.
pub(crate) fn display_names(names: &[Option<&str>]) -> Vec<Option<String>> {
    names.iter().map(|name| name.map(display_name)).collect()
}

/// The readable form of one name, or the name itself.
pub(crate) fn display_name(name: &str) -> String {
    render(name).unwrap_or_else(|| name.to_string())
}

/// The readable form of a name, or `None` when it has none: a name over
/// `MAX_RENDER_NAME_BYTES`, one no demangler reads, one that is neither
/// Swift nor Itanium C++, or one whose readable form is the name itself.
pub(crate) fn render(name: &str) -> Option<String> {
    if name.len() > MAX_RENDER_NAME_BYTES {
        return None;
    }
    let readable = if is_swift(name) {
        damsel_recon_catalog::swift::demangle(name).map(|demangled| demangled.display)
    } else if is_cpp(name) {
        LISTING_RENDERS.fetch_add(1, Ordering::Relaxed);
        LISTING.cpp(name)
    } else {
        None
    };
    readable.filter(|text| text != name)
}

fn is_cpp(name: &str) -> bool {
    name.starts_with("_Z") || name.starts_with("__Z")
}

fn is_swift(name: &str) -> bool {
    name.starts_with("_$s") || name.starts_with("$s")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLIC_ADD: &str = "_$s17DamselSwiftSample9publicAddyS2iF";

    #[test]
    fn swift_names_demangle() {
        assert_eq!(display_name(PUBLIC_ADD), "DamselSwiftSample.publicAdd");
        assert_eq!(
            display_name(&PUBLIC_ADD[1..]),
            "DamselSwiftSample.publicAdd"
        );
    }

    #[test]
    fn other_names_stay_as_they_are() {
        // A plain C name and a name no demangler reads stay as they are.
        for name in ["_main", "_Zinvalid", "_$", ""] {
            assert_eq!(display_name(name), name, "{name:?}");
        }
        // A C++ name, in the ELF and the Mach-O spelling, becomes readable.
        assert_eq!(display_name("_Z3fooi"), "foo(int)");
        assert_eq!(display_name("__ZN3foo3barEv"), "foo::bar()");
    }

    #[test]
    fn a_cpp_name_over_the_cap_is_not_parsed() {
        let name = |len: usize| format!("_Z{len}{}v", "a".repeat(len));
        let fits = name(4000);
        assert!(fits.len() <= damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(display_name(&fits), format!("{}()", "a".repeat(4000)));
        let over = name(4100);
        assert!(over.len() > damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(display_name(&over), over);
    }

    /// 300,000 names through `display_names`: every row comes back, the
    /// C++ ones readable, within a stated time in an unoptimised build.
    #[test]
    fn three_hundred_thousand_names_stay_within_the_time() {
        const COUNT: usize = 300_000;
        let names: Vec<String> = (0..COUNT)
            .map(|n| {
                // A number inside a valid, length-prefixed component.
                let id = format!("m{n}");
                let len = id.len();
                match n % 8 {
                    0 => format!("_Z{len}{id}PKci"),
                    1 => format!("_ZN4llvm{len}{id}C1Ev"),
                    2 => format!("_ZN{len}{id}4nextEv"),
                    3 => format!("_ZNK2ns{len}{id}3getEv"),
                    4 => format!("_ZTV{len}{id}"),
                    5 => format!("__Z{len}{id}ILi4EEvv"),
                    6 => format!("_ZN2ns{len}{id}D2Ev"),
                    _ => format!("_Z4swapI{len}{id}EvRT_S1_"),
                }
            })
            .collect();
        let refs: Vec<Option<&str>> = names.iter().map(|name| Some(name.as_str())).collect();
        let started = std::time::Instant::now();
        let shown = display_names(&refs);
        let elapsed = started.elapsed();
        eprintln!("display_names of {COUNT} names: {elapsed:?}");
        assert_eq!(shown.len(), COUNT);
        for (name, shown) in names.iter().zip(&shown) {
            let shown = shown.as_deref().expect("every row has a name");
            assert_ne!(shown, name, "{name} stays raw");
        }
        assert!(elapsed < std::time::Duration::from_secs(60), "{elapsed:?}");
    }

    #[test]
    fn a_name_over_the_cap_is_not_parsed() {
        // The same shape demangles under the cap and stays raw over it.
        let name =
            |length: usize| format!("_$s17DamselSwiftSample{length}{}yS2iF", "a".repeat(length));
        let fits = name(4000);
        assert!(fits.len() <= damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(
            display_name(&fits),
            format!("DamselSwiftSample.{}", "a".repeat(4000))
        );
        let over = name(4100);
        assert!(over.len() > damsel_project::nav::MAX_RENDER_NAME_BYTES);
        assert_eq!(display_name(&over), over);
    }

    #[test]
    fn display_names_keeps_rows_and_missing_names() {
        let names = [Some("_main"), None, Some(PUBLIC_ADD), Some("__Z3fooi")];
        let shown = display_names(&names);
        assert_eq!(shown[0].as_deref(), Some("_main"));
        assert_eq!(shown[1], None);
        assert_eq!(shown[2].as_deref(), Some("DamselSwiftSample.publicAdd"));
        assert_eq!(shown[3].as_deref(), Some("foo(int)"));
    }

    /// The doubling family: a short name with a readable form near the
    /// bound.
    fn long_name(n: usize) -> String {
        let levels: String = (0..9)
            .map(|level| format!("S_IS{level}_S{level}_E"))
            .collect();
        format!("_Z7m{n:06}1PIiiE{levels}")
    }

    #[test]
    fn the_id_holds_the_version_and_every_bound_and_budget_constant() {
        let id = index_id();
        for part in [
            format!("version={}", itanium::VERSION),
            format!("steps={}", DEFAULT_LIMITS.steps),
            format!("depth={}", DEFAULT_LIMITS.depth),
            format!("output={}", DEFAULT_LIMITS.output_bytes),
            format!("input={MAX_RENDER_NAME_BYTES}"),
            format!("budget-base-steps={BUDGET_BASE_STEPS}"),
            format!("budget-steps-per-name={BUDGET_STEPS_PER_NAME}"),
            format!("budget-base-bytes={BUDGET_BASE_BYTES}"),
            format!("budget-bytes-per-name={BUDGET_BYTES_PER_NAME}"),
            "stop-marker=empty-text".to_string(),
        ] {
            assert!(id.contains(&part), "{id} lacks {part}");
        }
    }

    #[test]
    fn the_index_renderer_takes_cpp_names_only() {
        let names = IndexNames::new();
        assert_eq!(names.render("_Z3fooi").as_deref(), Some("foo(int)"));
        assert_eq!(names.render("__Z3fooi").as_deref(), Some("foo(int)"));
        assert_eq!(names.render(PUBLIC_ADD), None);
        assert_eq!(names.render(&PUBLIC_ADD[1..]), None);
        assert_eq!(names.render("_main"), None);
        assert_eq!(names.render("_Zinvalid"), None);
        let over = format!("_Z{}{}v", 4100, "a".repeat(4100));
        assert_eq!(names.render(&over), None);
    }

    #[test]
    fn a_budget_is_reached_and_then_every_name_has_no_form() {
        let budget = NameBudget::new();
        let mut made = 0_u64;
        let mut first_without = None;
        for n in 0..2_000 {
            let name = long_name(n);
            match budget.cpp(&name) {
                Some(text) => {
                    assert!(first_without.is_none(), "a form after the budget: {n}");
                    made += text.len() as u64;
                }
                None => {
                    first_without.get_or_insert(n);
                }
            }
        }
        let reached_at = first_without.expect("the budget is reached") as u64;
        assert!(budget.reached());
        // Never more than the allowance for the names before it plus one name.
        assert!(
            made <= BUDGET_BASE_BYTES + BUDGET_BYTES_PER_NAME * (reached_at + 1) + 16_384,
            "{made} bytes in {reached_at} names"
        );
        // A reached budget stays reached.
        assert_eq!(budget.cpp("_Z3fooi"), None);
    }

    /// The budget is reached at the first name that sees more spent than the
    /// base plus the allowance for the names so far, this one included.
    #[test]
    fn the_budget_is_reached_at_the_name_after_the_allowance_is_over() {
        let budget = NameBudget::new();
        {
            let mut spent = budget.lock();
            spent.names = 9;
            // Over the allowance for ten names by one byte.
            spent.bytes = BUDGET_BASE_BYTES + BUDGET_BYTES_PER_NAME * 10 + 1;
        }
        assert_eq!(budget.cpp("_Z3fooi"), None);
        assert!(budget.reached());
        let budget = NameBudget::new();
        {
            let mut spent = budget.lock();
            spent.names = 9;
            // Exactly at it.
            spent.bytes = BUDGET_BASE_BYTES + BUDGET_BYTES_PER_NAME * 10;
        }
        assert_eq!(budget.cpp("_Z3fooi").as_deref(), Some("foo(int)"));
        assert!(!budget.reached());
        // The steps count the same way: over by one is reached, exactly at
        // the allowance is not.
        let budget = NameBudget::new();
        {
            let mut spent = budget.lock();
            spent.names = 9;
            spent.steps = BUDGET_BASE_STEPS + BUDGET_STEPS_PER_NAME * 10 + 1;
        }
        assert_eq!(budget.cpp("_Z3fooi"), None);
        let budget = NameBudget::new();
        {
            let mut spent = budget.lock();
            spent.names = 9;
            spent.steps = BUDGET_BASE_STEPS + BUDGET_STEPS_PER_NAME * 10;
        }
        assert_eq!(budget.cpp("_Z3fooi").as_deref(), Some("foo(int)"));
    }

    #[test]
    fn the_bytes_of_a_name_are_counted_from_its_text() {
        let budget = NameBudget::new();
        let text = budget.cpp("_Z3fooi").expect("readable");
        assert_eq!(budget.lock().bytes, text.len() as u64);
        assert_eq!(budget.lock().names, 1);
        assert!(budget.lock().steps > 0);
        // The reader counts every byte it writes, erased ones too, so for
        // this name `Usage::output_bytes` is more than the length of the text.
        let name = "_ZN4llvm10IPSCCPPass3runERNS_6ModuleERNS_15AnalysisManagerIS1_JEEE";
        let (result, usage) = itanium::demangle_with_usage(name, &DEFAULT_LIMITS);
        let text = result.expect("readable");
        assert!(usage.output_bytes > text.len());
        let budget = NameBudget::new();
        assert_eq!(budget.cpp(name).as_deref(), Some(text.as_str()));
        assert_eq!(budget.lock().bytes, text.len() as u64);
    }

    #[test]
    fn a_budget_is_safe_to_share_and_counts_every_name() {
        let budget = NameBudget::new();
        std::thread::scope(|scope| {
            for t in 0..4 {
                let budget = &budget;
                scope.spawn(move || {
                    for n in 0..250 {
                        let _ = budget.cpp(&format!("_Z3foo{t}x{n}i"));
                    }
                });
            }
        });
        assert_eq!(budget.lock().names, 1_000);
    }

    #[test]
    fn a_stored_form_is_shown_as_it_is() {
        assert_eq!(
            display_from_index("_Z3fooi", Some("stored".to_string())),
            "stored"
        );
        assert_eq!(display_from_index("_Z3fooi", None), "_Z3fooi");
        assert_eq!(
            display_from_index(PUBLIC_ADD, None),
            "DamselSwiftSample.publicAdd"
        );
    }
}
