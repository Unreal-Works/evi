use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=native/CMakeLists.txt");
    println!("cargo:rerun-if-changed=native/luau_lsp_shim.cpp");
    println!("cargo:rerun-if-changed=native/luau_coverage.cpp");
    println!("cargo:rerun-if-changed=native/luau_globals.cpp");
    println!("cargo:rerun-if-changed=native/mlua_extra.cpp");
    println!("cargo:rerun-if-changed=vendor/luau-lsp/CMakeLists.txt");
    println!("cargo:rerun-if-changed=vendor/luau-lsp/src/main.cpp");
    println!("cargo:rerun-if-changed=vendor/luau-lsp/src/AnalyzeCli.cpp");

    let dst = cmake::Config::new("native")
        .build_target("evi_luau_lsp")
        // Always compile Luau in Release mode so static analysis stays fast even in debug builds.
        .profile("Release")
        .build();

    let build_dir = dst.join("build");
    let lsp_dir = build_dir.join("luau-lsp");
    let luau_dir = lsp_dir.join("luau");

    add_search_path(&build_dir);
    add_search_path(&lsp_dir);
    add_search_path(&luau_dir);

    for lib in [
        "evi_luau_lsp",
        "Luau.LanguageServer",
        "Luau.Analysis",
        "Luau.Require",
        "Luau.Config",
        "Luau.Compiler",
        "Luau.Inliner",
        "Luau.CodeGen",
        "Luau.VM",
        "Luau.Bytecode",
        "Luau.Ast",
        "Luau.Common",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        "linux" | "freebsd" | "netbsd" | "openbsd" => {
            println!("cargo:rustc-link-lib=stdc++");
            println!("cargo:rustc-link-lib=m");
        }
        "macos" | "ios" => {
            println!("cargo:rustc-link-lib=c++");
        }
        _ => {}
    }
}

fn add_search_path(dir: &Path) {
    println!("cargo:rustc-link-search=native={}", dir.display());
    for sub in ["Release", "Debug", "RelWithDebInfo", "MinSizeRel"] {
        let candidate = dir.join(sub);
        if candidate.is_dir() {
            println!("cargo:rustc-link-search=native={}", candidate.display());
        }
    }
}
