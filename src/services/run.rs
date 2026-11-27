use anyhow::{Context, Result, bail, ensure};
use portable_pty::CommandBuilder;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
};
use tempfile::TempDir;

pub struct Run {
    file: PathBuf,
    folder: PathBuf,
    tools: PathBuf,
    language: Language,
    scratch: Option<TempDir>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Python,
    JavaScript,
    TypeScript,
    Go,
    Ruby,
    Php,
    Java,
    Lua,
    Shell,
    Rust,
    C,
    Cpp,
}

impl Language {
    fn for_file(file: &Path) -> Option<Self> {
        Some(
            match file.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                "py" | "pyw" => Self::Python,
                "js" | "mjs" | "cjs" => Self::JavaScript,
                "ts" | "mts" | "cts" => Self::TypeScript,
                "go" => Self::Go,
                "rb" => Self::Ruby,
                "php" => Self::Php,
                "java" => Self::Java,
                "lua" => Self::Lua,
                "sh" | "bash" => Self::Shell,
                "rs" => Self::Rust,
                "c" => Self::C,
                "cc" | "cpp" | "cxx" => Self::Cpp,
                _ => return None,
            },
        )
    }

    fn executables(self) -> &'static [&'static str] {
        match self {
            Self::Python => &["python3", "python"],
            Self::JavaScript | Self::TypeScript => &["node"],
            Self::Go => &["go"],
            Self::Ruby => &["ruby"],
            Self::Php => &["php"],
            Self::Java => &["java"],
            Self::Lua => &["lua", "lua5.4"],
            Self::Shell => &["bash"],
            Self::Rust => &["rustc"],
            Self::C => &["cc", "clang", "gcc"],
            Self::Cpp => &["c++", "clang++", "g++"],
        }
    }

    fn packages(self) -> [&'static str; 5] {
        // Debian/Ubuntu, Fedora, Arch, Homebrew, WinGet.
        match self {
            Self::JavaScript | Self::TypeScript => {
                ["nodejs", "nodejs", "nodejs", "node", "OpenJS.NodeJS.LTS"]
            }
            Self::Go => ["golang", "golang", "go", "go", "GoLang.Go"],
            Self::Ruby => ["ruby", "ruby", "ruby", "ruby", ""],
            Self::Php => ["php-cli", "php-cli", "php", "php", ""],
            Self::Java => [
                "default-jdk",
                "java-latest-openjdk-devel",
                "jdk-openjdk",
                "openjdk",
                "Microsoft.OpenJDK.21",
            ],
            Self::Lua => ["lua5.4", "lua", "lua", "lua", ""],
            Self::Shell => ["bash", "bash", "bash", "bash", ""],
            Self::Rust => [
                "rustc cargo",
                "rust cargo",
                "rust",
                "rust",
                "Rustlang.Rustup",
            ],
            Self::C | Self::Cpp => ["build-essential", "gcc gcc-c++", "gcc", "llvm", ""],
            Self::Python => unreachable!(),
        }
    }

    fn executable(self) -> Option<PathBuf> {
        self.executables().iter().find_map(|name| find_tool(name))
    }

    fn installer(self, cwd: &Path) -> Result<CommandBuilder> {
        let [apt, dnf, pacman, brew, winget] = self.packages();
        let options: &[(&str, &[&str], &str)] = if cfg!(windows) {
            &[(
                "winget",
                &["install", "--exact", "--source", "winget", "--id"],
                winget,
            )]
        } else if cfg!(target_os = "macos") {
            &[("brew", &["install"], brew)]
        } else {
            &[
                ("apt-get", &["install"], apt),
                ("dnf", &["install"], dnf),
                ("pacman", &["-S", "--needed"], pacman),
                ("brew", &["install"], brew),
            ]
        };
        for &(manager, args, packages) in options {
            if packages.is_empty() {
                continue;
            }
            if let Some(manager_path) = find_tool(manager) {
                let mut command = if matches!(manager, "apt-get" | "dnf" | "pacman")
                    && let Some(sudo) = find_tool("sudo")
                {
                    let mut command = CommandBuilder::new(sudo);
                    command.arg(manager_path);
                    command
                } else {
                    CommandBuilder::new(manager_path)
                };
                command.cwd(cwd);
                command.args(args);
                command.args(packages.split_whitespace());
                return Ok(command);
            }
        }
        bail!(
            "Install {} and make it available on PATH",
            self.executables().join(" or ")
        )
    }
}

impl Run {
    pub fn new(file: PathBuf, workspace: Option<&Path>, config: &Path) -> Result<Self> {
        let language =
            Language::for_file(&file).context("This file type has no built-in runner")?;
        ensure!(file.is_absolute(), "The file path must be absolute");
        let folder = workspace
            .filter(|root| file.starts_with(root))
            .or_else(|| file.parent())
            .context("The file has no parent folder")?
            .to_owned();
        Ok(Self {
            file,
            folder,
            tools: config.join("tools").join("uv"),
            language,
            scratch: None,
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn prepare(&mut self) -> Result<Vec<CommandBuilder>> {
        if self.language != Language::Python {
            return if self.language.executable().is_some() {
                Ok(Vec::new())
            } else {
                Ok(vec![self.language.installer(&self.folder)?])
            };
        }
        let venv = self.folder.join(".venv");
        let python = python_bin(&self.folder).join(exe("python"));
        if python.is_file() {
            if python_check(&python, "import pip") {
                return Ok(Vec::new());
            }
            let (mut setup, uv) = self.uv()?;
            let mut seed = self.command(uv);
            seed.args(["--no-config", "pip", "install", "--python"]);
            seed.arg(python);
            seed.arg("pip");
            setup.push(seed);
            return Ok(setup);
        }
        ensure!(
            !venv.exists() || venv.join("pyvenv.cfg").is_file(),
            "{} already exists and is not a Python environment",
            venv.display()
        );
        if let Some(system) = Language::Python.executables().iter().find_map(|name| {
            find_tool(name).filter(|path| python_check(path, "import ensurepip, tkinter, venv"))
        }) {
            let mut create = self.command(system);
            create.args(["-I", "-m", "venv"]);
            create.arg(venv);
            return Ok(vec![create]);
        }
        let (mut setup, uv) = self.uv()?;
        let mut create = self.command(uv);
        create.args([
            "--no-config",
            "venv",
            "--managed-python",
            "--seed",
            "--allow-existing",
        ]);
        create.arg(venv);
        setup.push(create);
        Ok(setup)
    }

    fn uv(&mut self) -> Result<(Vec<CommandBuilder>, PathBuf)> {
        let uv = self.tools.join(exe("uv"));
        if uv.is_file() {
            return Ok((Vec::new(), uv));
        }
        if let Some(uv) = find_tool("uv") {
            return Ok((Vec::new(), uv));
        }
        let scratch = tempfile::tempdir()?;
        let (url, filename) = if cfg!(windows) {
            ("https://astral.sh/uv/install.ps1", "install.ps1")
        } else {
            ("https://astral.sh/uv/install.sh", "install.sh")
        };
        let script = scratch.path().join(filename);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(45)))
            .build()
            .into();
        let response = agent.get(url).call().context("Download the uv installer")?;
        std::io::copy(
            &mut response.into_body().into_reader(),
            &mut fs::File::create(&script)?,
        )?;
        self.scratch = Some(scratch);
        let mut install = if cfg!(windows) {
            let mut command = self.command("powershell.exe");
            command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            command
        } else {
            self.command("/bin/sh")
        };
        install.arg(script);
        install.env("UV_UNMANAGED_INSTALL", &self.tools);
        Ok((vec![install], uv))
    }

    pub fn commands(&mut self) -> Result<Vec<CommandBuilder>> {
        let tool = if self.language == Language::Python {
            let python = python_bin(&self.folder).join(exe("python"));
            ensure!(python.is_file(), "Python environment could not be created");
            python
        } else {
            self.language.executable().with_context(|| {
                format!(
                    "Cannot find {} on PATH after setup",
                    self.language.executables().join(" or ")
                )
            })?
        };
        let mut command = self.command(tool);
        match self.language {
            Language::Python => command.arg("-u"),
            Language::TypeScript => command.arg("--experimental-strip-types"),
            Language::Go => command.arg("run"),
            Language::Rust => {
                if let Some(manifest) = self
                    .file
                    .parent()
                    .into_iter()
                    .flat_map(Path::ancestors)
                    .take_while(|dir| dir.starts_with(&self.folder))
                    .map(|dir| dir.join("Cargo.toml"))
                    .find(|manifest| manifest.is_file())
                {
                    let cargo = find_tool("cargo").context("Cargo is required for this project")?;
                    let mut command = self.command(cargo);
                    command.args(["run", "--manifest-path"]);
                    command.arg(manifest);
                    return Ok(vec![command]);
                }
                return self.compile(command);
            }
            Language::C | Language::Cpp => return self.compile(command),
            _ => {}
        }
        command.arg(&self.file);
        Ok(vec![command])
    }

    fn compile(&mut self, mut compiler: CommandBuilder) -> Result<Vec<CommandBuilder>> {
        let scratch = tempfile::tempdir()?;
        let binary = scratch.path().join(exe("program"));
        compiler.arg(&self.file);
        compiler.arg("-o");
        compiler.arg(&binary);
        self.scratch = Some(scratch);
        Ok(vec![compiler, self.command(binary)])
    }

    fn command(&self, tool: impl AsRef<std::ffi::OsStr>) -> CommandBuilder {
        let mut command = CommandBuilder::new(tool);
        command.cwd(&self.folder);
        command
    }
}

pub(super) fn python_bin(folder: &Path) -> PathBuf {
    folder
        .join(".venv")
        .join(if cfg!(windows) { "Scripts" } else { "bin" })
}

fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

fn python_check(path: &Path, check: &str) -> bool {
    // Avoid Windows' Microsoft Store aliases as well as imports from the workspace.
    !path
        .components()
        .any(|part| part.as_os_str() == "WindowsApps")
        && super::background_command(path)
            .args(["-I", "-c", check])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<_> = env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .collect();
    if let Some(home) = env::home_dir() {
        dirs.extend([home.join(".local/bin"), home.join(".cargo/bin")]);
    }
    if cfg!(windows) {
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            dirs.extend([
                local.join("Microsoft/WindowsApps"),
                local.join("Microsoft/WinGet/Links"),
            ]);
        }
        if let Some(programs) = env::var_os("ProgramFiles") {
            let programs = PathBuf::from(programs);
            dirs.extend([
                programs.join("nodejs"),
                programs.join("Go/bin"),
                programs.join("Git/bin"),
            ]);
            if name == "java" {
                for entry in fs::read_dir(programs.join("Microsoft"))
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    if entry.file_name().to_string_lossy().starts_with("jdk-") {
                        dirs.push(entry.path().join("bin"));
                    }
                }
            }
        }
    } else {
        dirs.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ]);
        if cfg!(target_os = "macos") && name == "java" {
            for prefix in ["/opt/homebrew", "/usr/local"] {
                dirs.insert(0, Path::new(prefix).join("opt/openjdk/bin"));
            }
            // /usr/bin/java is an OS placeholder until a JDK is installed.
            if let Ok(homes) = fs::read_dir("/Library/Java/JavaVirtualMachines") {
                dirs.extend(
                    homes
                        .flatten()
                        .map(|entry| entry.path().join("Contents/Home/bin")),
                );
            }
            dirs.retain(|dir| dir != Path::new("/usr/bin"));
        }
    }
    let binary = exe(name);
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&binary))
        .find(|path| {
            let Ok(metadata) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            metadata.is_file()
        })
}
