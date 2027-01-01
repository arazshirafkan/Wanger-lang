//! Everything the driver needs to know about the platform a program is built for. The rest of the
//! compiler is platform-independent; the runtime's differences are in its "platform" section.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
    Wasi,
}

#[derive(Clone, Debug)]
pub struct Target {
    /// As passed to clang; `None` for the machine we are running on.
    pub triple: Option<String>,
    pub os: Os,
    pub x86: bool,
}

impl Target {
    pub fn host() -> Target {
        let os = match std::env::consts::OS {
            "macos" => Os::MacOs,
            "windows" => Os::Windows,
            _ => Os::Linux,
        };
        Target { triple: None, os, x86: cfg!(target_arch = "x86_64") }
    }

    pub fn parse(triple: &str) -> Result<Target, String> {
        let os = match triple {
            t if t.contains("linux") => Os::Linux,
            t if t.contains("darwin") || t.contains("macos") => Os::MacOs,
            t if t.contains("windows") => Os::Windows,
            t if t.contains("wasi") => Os::Wasi,
            _ => return Err(format!("unknown target `{triple}`; try aarch64-linux-gnu, arm64-apple-macos, x86_64-pc-windows-msvc or wasm32-wasi")),
        };
        Ok(Target { triple: Some(triple.into()), os, x86: triple.starts_with("x86_64") })
    }

    /// Large stack frames must touch every page, or they could jump over the guard page. Other
    /// platforms do this without being asked, or (WebAssembly) check all accesses.
    pub fn stack_probes(&self) -> bool {
        self.x86 && self.os == Os::Linux
    }

    pub fn exe_suffix(&self) -> &'static str {
        match self.os {
            Os::Windows => ".exe",
            Os::Wasi => ".wasm",
            _ => "",
        }
    }

    /// Options for clang, before the input files.
    pub fn flags(&self, release: bool) -> Vec<String> {
        let mut v: Vec<&str> = vec![];
        if release {
            v.push("-flto");
            v.extend(match self.os {
                Os::Linux => &["-fuse-ld=lld", "-Wl,--gc-sections", "-Wl,-s"][..],
                Os::MacOs => &["-Wl,-dead_strip", "-Wl,-x"],
                Os::Windows => &["-fuse-ld=lld"],
                Os::Wasi => &["-Wl,--strip-all"],
            });
        }
        if self.os == Os::Wasi {
            // Put the stack first, so that overflowing it traps instead of overwriting data.
            v.extend(["-Wl,-z,stack-size=8388608", "-Wl,--stack-first"]);
        }
        if self.os == Os::Windows {
            // The default is 1 MiB; the other systems give the main thread 8.
            v.push("-Wl,/STACK:8388608");
        }
        let mut v: Vec<String> = v.into_iter().map(String::from).collect();
        v.extend(self.triple.iter().map(|t| format!("--target={t}")));
        v.extend(std::env::var("WANGER_SYSROOT").ok().map(|s| format!("--sysroot={s}")));
        v
    }

    /// Libraries, after the input files.
    pub fn libs(&self) -> &'static [&'static str] {
        match self.os {
            Os::Windows => &["-lws2_32"],
            Os::Wasi => &[],
            _ => &["-pthread", "-lm"],
        }
    }
}
