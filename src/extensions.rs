use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
};
use tempfile::{NamedTempFile, tempdir_in};

const HOST: &str = include_str!("../extension-host/host.cjs");
const API: &str = include_str!("../extension-host/vscode.cjs");
const MAX_ARCHIVE: u64 = 256 * 1024 * 1024;
const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub publisher: String,
    pub name: String,
    pub version: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub main: Option<String>,
    #[serde(default)]
    pub extension_dependencies: Vec<String>,
    #[serde(default)]
    pub contributes: Value,
}

impl Manifest {
    pub fn id(&self) -> String {
        format!("{}.{}", self.publisher, self.name).to_ascii_lowercase()
    }
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub path: PathBuf,
    pub manifest: Manifest,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct Store(pub PathBuf);

fn id_parts(id: &str) -> Result<(&str, &str)> {
    let (publisher, name) = id
        .split_once('.')
        .ok_or_else(|| anyhow!("Expected publisher.extension"))?;
    for part in [publisher, name] {
        ensure!(
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "Invalid extension identifier"
        );
    }
    Ok((publisher, name))
}

impl Store {
    pub fn list(&self) -> Vec<Installed> {
        let mut result: Vec<_> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !entry.file_type().ok()?.is_dir()
                    || entry.file_name().to_string_lossy().starts_with('.')
                {
                    return None;
                }
                let manifest: Manifest =
                    serde_json::from_reader(File::open(path.join("package.json")).ok()?).ok()?;
                (manifest.id() == entry.file_name().to_string_lossy()).then(|| Installed {
                    enabled: !path.join(".vela-disabled").exists(),
                    path,
                    manifest,
                })
            })
            .collect();
        result.sort_by_key(|item| item.manifest.id());
        result
    }

    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.0)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.0.join(".vela-lock"))?;
        file.lock()?;
        Ok(file)
    }

    pub fn install_vsix(&self, archive: &Path) -> Result<Manifest> {
        let _lock = self.lock()?;
        self.install_archive(archive, &mut HashSet::new())
    }

    fn install_archive(&self, archive: &Path, chain: &mut HashSet<String>) -> Result<Manifest> {
        let file = File::open(archive)?;
        ensure!(
            file.metadata()?.len() <= MAX_ARCHIVE,
            "VSIX exceeds 256 MiB"
        );
        let mut archive = zip::ZipArchive::new(file)?;
        ensure!(archive.len() <= 25_000, "Too many files in VSIX");
        let manifest: Manifest = serde_json::from_reader(
            archive
                .by_name("extension/package.json")?
                .take(4 * 1024 * 1024),
        )
        .context("Read extension/package.json")?;
        id_parts(&manifest.id())?;
        let id = manifest.id();
        ensure!(
            chain.insert(id.clone()),
            "Cyclic extension dependency involving {id}"
        );
        let result = (|| {
            for dependency in &manifest.extension_dependencies {
                id_parts(dependency)?;
                let key = dependency.to_ascii_lowercase();
                if !self.0.join(&key).join("package.json").is_file() || chain.contains(&key) {
                    self.install_from_registry(dependency, None, chain)?;
                }
            }

            fs::create_dir_all(&self.0)?;
            let staging = tempdir_in(&self.0)?;
            let unpacked = staging.path().join("extension");
            fs::create_dir(&unpacked)?;
            let mut remaining = MAX_UNPACKED;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index)?;
                let safe = entry
                    .enclosed_name()
                    .ok_or_else(|| anyhow!("Unsafe VSIX entry"))?;
                let Ok(relative) = safe.strip_prefix("extension") else {
                    continue;
                };
                if relative.as_os_str().is_empty() {
                    continue;
                }
                ensure!(
                    !entry.is_symlink() && relative != Path::new(".vela-disabled"),
                    "Unsupported VSIX entry"
                );
                let path = unpacked.join(relative);
                if entry.is_dir() {
                    fs::create_dir_all(&path)?;
                    continue;
                }
                fs::create_dir_all(path.parent().unwrap())?;
                ensure!(
                    entry.size() <= remaining,
                    "VSIX exceeds unpacked size limit"
                );
                let mut dest = File::create_new(&path)?;
                let expected = entry.size();
                let actual = io::copy(&mut entry.by_ref().take(expected + 1), &mut dest)?;
                ensure!(actual == expected, "Invalid VSIX entry length");
                remaining -= actual;
                #[cfg(unix)]
                if let Some(mode) = entry.unix_mode() {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777))?;
                }
            }

            let destination = self.0.join(&id);
            let backup = staging.path().join("previous");
            if destination.exists() {
                if destination.join(".vela-disabled").exists() {
                    File::create_new(unpacked.join(".vela-disabled"))?;
                }
                fs::rename(&destination, &backup)?;
            }
            if let Err(error) = fs::rename(&unpacked, &destination) {
                if backup.exists() {
                    if let Err(restore) = fs::rename(&backup, &destination) {
                        let retained = staging.keep();
                        bail!(
                            "Install failed ({error}); restore failed ({restore}); backup at {}",
                            retained.display()
                        );
                    }
                }
                return Err(error.into());
            }
            Ok(manifest)
        })();
        chain.remove(&id);
        result
    }

    pub fn install(&self, id: &str, version: Option<&str>) -> Result<Manifest> {
        let _lock = self.lock()?;
        self.install_from_registry(id, version, &mut HashSet::new())
    }

    fn install_from_registry(
        &self,
        id: &str,
        version: Option<&str>,
        chain: &mut HashSet<String>,
    ) -> Result<Manifest> {
        let (publisher, name) = id_parts(id)?;
        ensure!(
            !chain.contains(&id.to_ascii_lowercase()),
            "Cyclic extension dependency involving {id}"
        );
        let mut endpoint = url::Url::parse("https://open-vsx.org/api/")?;
        endpoint
            .path_segments_mut()
            .map_err(|()| anyhow!("Invalid registry URL"))?
            .pop_if_empty()
            .extend([publisher, name, version.unwrap_or("latest")]);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(45)))
            .build()
            .into();
        let metadata: Value = agent
            .get(endpoint.as_str())
            .call()?
            .body_mut()
            .read_json()?;
        let download = metadata
            .pointer("/files/download")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("No download available for {id}"))?;
        let download_url = url::Url::parse(download)?;
        ensure!(
            download_url.scheme() == "https",
            "Registry download must use HTTPS"
        );
        fs::create_dir_all(&self.0)?;
        let mut package = NamedTempFile::new_in(&self.0)?;
        let mut response = agent.get(download).call()?;
        ensure!(
            io::copy(
                &mut response.body_mut().as_reader().take(MAX_ARCHIVE + 1),
                package.as_file_mut()
            )? <= MAX_ARCHIVE,
            "VSIX exceeds 256 MiB"
        );
        let mut zip = zip::ZipArchive::new(package.reopen()?)?;
        let identity: Manifest =
            serde_json::from_reader(zip.by_name("extension/package.json")?.take(4 * 1024 * 1024))?;
        ensure!(
            identity.id().eq_ignore_ascii_case(id),
            "Registry download has unexpected extension identifier"
        );
        self.install_archive(package.path(), chain)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.installed_path(id)?.join(".vela-disabled");
        if enabled {
            match fs::remove_file(path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                result => result?,
            }
        } else {
            File::create(path)?;
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.installed_path(id)?;
        let trash = tempdir_in(&self.0)?;
        fs::rename(path, trash.path().join("removed"))?;
        trash.close()?;
        Ok(())
    }

    fn installed_path(&self, id: &str) -> Result<PathBuf> {
        id_parts(id)?;
        self.list()
            .into_iter()
            .find(|entry| entry.manifest.id().eq_ignore_ascii_case(id))
            .map(|entry| entry.path)
            .ok_or_else(|| anyhow!("{id} is not installed"))
    }
}

#[derive(Debug)]
pub enum HostEvent {
    Message(Value),
    Exit,
}

pub struct Host {
    child: Option<Child>,
    outbound: Option<async_channel::Sender<Value>>,
    _scripts: tempfile::TempDir,
}

impl Host {
    pub fn start(
        store: &Store,
        folder: Option<&Path>,
        events: async_channel::Sender<HostEvent>,
    ) -> Result<Self> {
        let scripts = tempfile::tempdir()?;
        fs::write(scripts.path().join("host.cjs"), HOST)?;
        fs::write(scripts.path().join("vscode.cjs"), API)?;
        fs::write(
            scripts.path().join("textmate.cjs"),
            include_str!("../extension-host/textmate.cjs"),
        )?;
        fs::write(
            scripts.path().join("textmate-engine.cjs"),
            include_bytes!("../third_party/vscode-textmate/main.cjs"),
        )?;
        fs::write(
            scripts.path().join("oniguruma-engine.cjs"),
            include_bytes!("../third_party/vscode-oniguruma/main.cjs"),
        )?;
        fs::write(
            scripts.path().join("onig.wasm"),
            include_bytes!("../third_party/vscode-oniguruma/onig.wasm"),
        )?;
        let mut command = Command::new("node");
        command.arg(scripts.path().join("host.cjs")).arg(&store.0);
        if let Some(folder) = folder {
            command.arg(folder);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Start Node.js extension host")?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (outbound, queue) = async_channel::bounded(128);
        std::thread::spawn(move || write_host(stdin, queue));
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            const MAX_LINE: u64 = 32 * 1024 * 1024;
            loop {
                line.clear();
                match reader.by_ref().take(MAX_LINE + 1).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(read) if read as u64 > MAX_LINE => break,
                    Ok(_) => {
                        if let Ok(value) = serde_json::from_str(&line)
                            && events.send_blocking(HostEvent::Message(value)).is_err()
                        {
                            return;
                        }
                    }
                }
            }
            let _ = events.send_blocking(HostEvent::Exit);
        });
        Ok(Self {
            child: Some(child),
            outbound: Some(outbound),
            _scripts: scripts,
        })
    }

    pub fn send(&self, method: &str, params: Value) -> Result<()> {
        self.outbound
            .as_ref()
            .unwrap()
            .try_send(json!({ "method": method, "params": params }))?;
        Ok(())
    }

    pub fn respond(&self, id: &Value, result: Value, error: Option<String>) -> Result<()> {
        self.outbound
            .as_ref()
            .unwrap()
            .try_send(json!({ "id": id, "result": result, "error": error }))?;
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.outbound.take();
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

fn write_host(mut stdin: ChildStdin, queue: async_channel::Receiver<Value>) {
    while let Ok(message) = queue.recv_blocking() {
        if serde_json::to_writer(&mut stdin, &message).is_err() || stdin.write_all(b"\n").is_err() {
            break;
        }
    }
}
