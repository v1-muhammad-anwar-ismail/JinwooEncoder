fn main() {
    println!("cargo:rerun-if-changed=assets/jinwoo.rc");
    println!("cargo:rerun-if-changed=assets/jinwoo.ico");

    if cfg!(target_os = "windows") {
        let res = std::path::Path::new("assets/jinwoo.res");
        let rc = std::path::Path::new("assets/jinwoo.rc");
        let windres_candidates = [
            "windres",
            r"C:\msys64\ucrt64\bin\windres.exe",
            r"C:\msys64\mingw64\bin\windres.exe",
            r"C:\Strawberry\c\bin\windres.exe",
        ];

        for bin in windres_candidates {
            if let Ok(out) = std::process::Command::new(bin)
                .args(["-i"])
                .arg(rc)
                .args(["-O", "coff", "-F", "pe-x86-64", "-o"])
                .arg(res)
                .output()
            {
                if out.status.success() && res.is_file() {
                    if let Ok(abs) = std::fs::canonicalize(res) {
                        println!("cargo:rustc-link-arg-bin=jinwoo-encoder={}", abs.display());
                    }
                    break;
                }
            }
        }
    }
}
