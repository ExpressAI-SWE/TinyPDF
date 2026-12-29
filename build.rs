fn main() {
    stage_pdfium();
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_icon();
    }
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/macos.m");
        let obj = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("macos.o");
        assert!(
            std::process::Command::new("clang")
                .args(["-fobjc-arc", "-fmodules", "-c", "src/macos.m", "-o"])
                .arg(&obj)
                .status()
                .unwrap()
                .success()
        );
        println!("cargo:rustc-link-arg={}", obj.display());
        for framework in [
            "AppKit",
            "Vision",
            "AVFoundation",
            "CoreGraphics",
            "Foundation",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new().with_edition((1, 19)),
    )
    .expect("compile TinyPDF UI");
}

fn stage_pdfium() {
    use std::{env, fs, path::PathBuf, process::Command};

    let (platform, name) = match env::var("TARGET").unwrap().as_str() {
        "x86_64-unknown-linux-gnu" => ("linux-x64", "libpdfium.so"),
        "aarch64-unknown-linux-gnu" => ("linux-arm64", "libpdfium.so"),
        "x86_64-apple-darwin" => ("mac-x64", "libpdfium.dylib"),
        "aarch64-apple-darwin" => ("mac-arm64", "libpdfium.dylib"),
        "x86_64-pc-windows-msvc" => ("win-x64", "pdfium.dll"),
        "aarch64-pc-windows-msvc" => ("win-arm64", "pdfium.dll"),
        _ => return,
    };
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let script = root.join("scripts/prepare-pdfium.ps1");
    let supplied = env::var_os("TINYPDF_PDFIUM_ARCHIVE").map(PathBuf::from);
    let archive = supplied
        .as_ref()
        .map(|path| root.join(path))
        .unwrap_or_else(|| root.join(format!("target/pdfium-download/pdfium-{platform}.tgz")));
    // Cargo versions differ in how many package directories follow build/.
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let profile = out
        .ancestors()
        .find(|dir| dir.ends_with("build"))
        .and_then(std::path::Path::parent)
        .expect("Cargo profile directory");
    let runtime = profile.join(name);
    let test_runtime = profile.join("deps").join(name);
    let local_runtime = out.join(name);
    println!("cargo:rerun-if-env-changed=TINYPDF_PDFIUM_ARCHIVE");
    for path in [&script, &archive, &runtime, &test_runtime, &local_runtime] {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let mut prepare = if cfg!(target_os = "linux") && platform.starts_with("linux") {
        println!("cargo:rerun-if-changed=scripts/pdfium-linux.sh");
        let mut command = Command::new("bash");
        command
            .arg(root.join("scripts/pdfium-linux.sh"))
            .arg(platform)
            .arg(&archive)
            .arg(&out);
        if supplied.is_some() {
            command.arg("offline");
        }
        command
    } else {
        let mut prepare = Command::new("pwsh");
        prepare
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(script)
            .args(["-Platform", platform]);
        if supplied.is_some() {
            prepare.arg("-Archive").arg(archive);
        }
        prepare
    };
    let output = prepare.output().expect("launch PDFium preparation script");
    assert!(
        output.status.success(),
        "Could not prepare PDFium: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let source = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let bytes = fs::read(&source).expect("read prepared PDFium runtime");
    for path in [runtime, test_runtime, local_runtime] {
        if fs::read(&path)
            .as_deref()
            .is_ok_and(|current| current == bytes)
        {
            continue;
        }
        fs::create_dir_all(path.parent().unwrap()).expect("create Cargo artifact directory");
        fs::write(&path, &bytes)
            .unwrap_or_else(|error| panic!("Could not stage {}: {error}", path.display()));
    }
}

#[cfg(windows)]
fn embed_windows_icon() {
    use std::{env, path::PathBuf};

    // The shell reads the PE icon before the application window exists.
    let target = env::var("TARGET").expect("Cargo target");
    let rc =
        cc::windows_registry::find_tool(&target, "rc.exe").expect("Windows SDK resource compiler");
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("tinypdf.res");
    println!("cargo:rerun-if-changed=assets/tinypdf.ico");
    println!("cargo:rerun-if-changed=assets/tinypdf.rc");
    let status = rc
        .to_command()
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg("assets/tinypdf.rc")
        .status()
        .expect("run Windows SDK resource compiler");
    assert!(
        status.success(),
        "Could not compile the TinyPDF icon resource"
    );
    println!("cargo:rustc-link-arg-bin=tinypdf={}", resource.display());
}
