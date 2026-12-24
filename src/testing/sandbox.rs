//! Lets Jest's sandbox run modules at full speed.
//!
//! Jest gives every module its own `script`, `require`, fake timers and so on
//! by changing the module's environment with `setfenv`. That turns off Luau's
//! fast calls to built-in functions in the module, such as `math.floor`.
//!
//! Most modules only read those globals. In them, evi has Jest put local
//! variables with the same names in front of the source instead, and leaves the
//! environment alone. What the module sees is the same. Modules for which that
//! doesn't hold, such as those that assign to globals, keep Jest's way.

use std::ffi::{CStr, c_char, c_void};

use rbx_dom_weak::InstanceBuilder;
use rbx_dom_weak::types::Ref;

use crate::parallel;
use crate::testing::coverage::instrument::header_lines;
use crate::testing::place::{self, Place};

/// The globals that Jest replaces in a module, other than `math`.
const REPLACED: &[&str] = &[
    "script",
    "game",
    "workspace",
    "plugin",
    "Game",
    "Workspace",
    "require",
    "delay",
    "tick",
    "time",
    "DateTime",
    "os",
    "task",
    "print",
    "warn",
];

const READ: u32 = 0;
const MEMBER: u32 = 1;

unsafe extern "C" {
    fn evi_luau_globals(
        source: *const c_char,
        length: usize,
        context: *mut c_void,
        callback: extern "C" fn(*mut c_void, u32, *const c_char, *const c_char),
    );
}

/// The locals that a module needs in place of its globals, or `None` when
/// locals can't stand in for them.
#[derive(Debug)]
struct Locals(Option<Vec<&'static str>>);

extern "C" fn collect(
    context: *mut c_void,
    usage: u32,
    name: *const c_char,
    member: *const c_char,
) {
    // SAFETY: `locals` passes a `Locals` that outlives the call, and the C++
    // side passes strings that are valid for the duration of this callback.
    let (locals, name) = unsafe { (&mut *context.cast::<Locals>(), CStr::from_ptr(name)) };
    let Some(names) = &mut locals.0 else {
        return;
    };
    let needed = match (usage, name.to_bytes()) {
        // They would find or change an environment without Jest's changes.
        (READ | MEMBER, b"getfenv" | b"setfenv") => {
            locals.0 = None;
            return;
        }
        // Only `math.random` can be mocked. A local `math` would make every
        // other function in it slow too, so only have one where it matters.
        // SAFETY: a member always comes with its name.
        (MEMBER, b"math") if unsafe { CStr::from_ptr(member) } != c"random" => None,
        (READ | MEMBER, b"math") => Some("math"),
        (READ | MEMBER, name) => REPLACED
            .iter()
            .copied()
            .find(|replaced| replaced.as_bytes() == name),
        // Writes to a global, which would still be there when Jest runs the
        // module again, `...`, which would hold the values of the locals, and
        // syntax errors.
        _ => {
            locals.0 = None;
            return;
        }
    };
    if let Some(name) = needed
        && !names.contains(&name)
    {
        names.push(name);
    }
}

fn locals(source: &str) -> Option<Vec<&'static str>> {
    let mut locals = Locals(Some(Vec::new()));
    // SAFETY: the pointers stay valid for this call, which doesn't keep them.
    unsafe {
        evi_luau_globals(
            source.as_ptr().cast(),
            source.len(),
            (&raw mut locals).cast(),
            collect,
        );
    }
    locals.0
}

/// A folder that tells the runner which modules can have locals. Each entry
/// points to one, and its name holds the length of the source that evi looked
/// at, the line to put them on and their names.
pub fn describe(place: &Place) -> InstanceBuilder {
    let modules: Vec<(Ref, &str)> = place
        .dom
        .descendants()
        .filter(|instance| instance.class.as_str() == "ModuleScript")
        .map(|instance| (instance.referent(), place::source(instance)))
        .collect();
    let entries = parallel::map(&modules, |(id, source)| {
        let names = locals(source)?;
        // Directives such as `--!native` only count above all code.
        let line = header_lines(&source.split_inclusive('\n').collect::<Vec<_>>());
        Some(
            InstanceBuilder::new("ObjectValue")
                .with_name(format!("{} {line} {}", source.len(), names.join(" ")).trim_end())
                .with_property("Value", *id),
        )
    });
    InstanceBuilder::new("Folder")
        .with_name("Locals")
        .with_children(entries.into_iter().flatten())
}

/// Make Jest's runtime use the locals. `None` if this Jest works differently.
pub fn patch_runtime(source: &str) -> Option<String> {
    const PARTS: &[(&str, &str)] = &[
        (
            "= loadmodule(modulePath)",
            "= __evi_sandbox.load(loadmodule, modulePath)",
        ),
        (
            "getfenv(moduleFunction)",
            "__evi_sandbox.getfenv(moduleFunction, modulePath)",
        ),
        (
            "setfenv(moduleFunction, mockedSandboxEnvironment :: any)\n\
             \tlocal moduleResult = table.pack(moduleFunction())",
            "local moduleResult = table.pack(moduleFunction(\
             __evi_sandbox.enter(moduleFunction, mockedSandboxEnvironment)))",
        ),
    ];
    let mut patched = source.to_string();
    for (original, replacement) in PARTS {
        if !patched.contains(original) {
            return None;
        }
        patched = patched.replace(original, replacement);
    }
    Some(format!(
        "local __evi_sandbox = (function()\n{}\nend)()\n{patched}",
        include_str!("sandbox.luau")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_globals_that_a_module_needs() {
        let source = "--!strict\n\
             local Shared = require(script.Parent)\n\
             local function wait(time) return task.wait(time + os.clock()) end\n\
             return { print = wait, half = math.floor(1 / 2), Shared }\n";
        assert_eq!(
            locals(source).unwrap(),
            ["require", "script", "task", "os"],
            "neither the parameter `time` nor the field `print` is a global"
        );
        assert_eq!(locals("return 1").unwrap(), [] as [&str; 0]);
    }

    #[test]
    fn math_stays_fast_unless_it_can_be_mocked() {
        assert!(locals("return math.floor(1)").unwrap().is_empty());
        for source in [
            "return math.random()",
            "local m = math return m.random()",
            "return math['random']()",
            "function math.half(x) return x / 2 end",
        ] {
            assert_eq!(locals(source).unwrap(), ["math"], "{source}");
        }
    }

    #[test]
    fn modules_that_need_their_own_environment_keep_it() {
        for source in [
            "count = 1",
            "count += 1",
            "function helper() end",
            "return getfenv(2).script",
            "setfenv(1, {})",
            "local first = ...",
            "local = 1",
        ] {
            assert!(locals(source).is_none(), "{source}");
        }
        // Functions can have them, though.
        assert!(locals("return function(...) return ... end").is_some());
    }
}
