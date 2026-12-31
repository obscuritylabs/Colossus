//! Link the pixel presenter only; the browser engine remains in its separate host.
use std::{env, path::PathBuf};

pub(super) fn link() {
    println!("cargo:rustc-check-cfg=cfg(colossus_browser_presenter_linked)");
    println!("cargo:rerun-if-env-changed=COLOSSUS_BROWSER_PRESENTER_NATIVE_LIB_DIR");
    let windows = env::var_os("CARGO_FEATURE_WINDOWS_BROWSER_FUNCTIONAL_PREVIEW").is_some();
    let macos = env::var_os("CARGO_FEATURE_MACOS_BROWSER_FUNCTIONAL_PREVIEW").is_some();
    if !windows && !macos {
        return;
    }
    assert!(
        windows != macos
            && if windows {
                env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
                    && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
                    && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
            } else {
                env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
                    && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
            },
        "select the matching functional browser presenter for Windows x64 MSVC or Apple Silicon"
    );
    assert!(
        env::var_os("CARGO_FEATURE_CEF_PREVIEW").is_none()
            && env::var_os("CARGO_FEATURE_NATIVE_TEST_DRIVER").is_none(),
        "the functional browser presenter cannot link CEF or native test bridges"
    );
    let directory = PathBuf::from(
        env::var_os("COLOSSUS_BROWSER_PRESENTER_NATIVE_LIB_DIR")
            .expect("functional preview requires the reviewed native presenter library directory"),
    )
    .canonicalize()
    .expect("functional browser presenter library directory must exist");
    let archive = directory.join(if macos {
        "libcolossus_browser_presenter.a"
    } else {
        "colossus_browser_presenter.lib"
    });
    assert!(
        archive.is_file(),
        "functional browser presenter archive is absent"
    );
    println!("cargo:rerun-if-changed={}", archive.display());
    println!("cargo:rustc-link-search=native={}", directory.display());
    println!("cargo:rustc-link-lib=static=colossus_browser_presenter");
    if macos {
        println!("cargo:rustc-link-lib=framework=Cocoa");
        println!("cargo:rustc-link-lib=c++");
    } else {
        for library in ["comctl32", "dwmapi", "gdi32", "imm32", "user32"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
    println!("cargo:rustc-cfg=colossus_browser_presenter_linked");
}
