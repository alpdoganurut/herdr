//! The bundled browser sidecar (fork): `host.mjs` (the Playwright driver),
//! `extract.mjs` (main-content → markdown), `activity.mjs` (the activity
//! overlay and the companion driver), `package.json` + `package-lock.json`
//! (playwright-core pinned), `smoke.mjs` (a live check) and the companion
//! extension (`companion/`: tab groups), embedded in the binary and installed into
//! `state_dir()/browser/host/` by `herdr browser setup` (which then runs
//! `npm ci`) and refreshed by the server when only the scripts changed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::api::schema::BrowserRuntimeInfo;

/// The directory under the browser home the sidecar lives in.
pub const HOST_DIR: &str = "host";
/// The sidecar entry point.
pub const ENTRY: &str = "host.mjs";
/// The companion extension directory under `HOST_DIR` (`--load-extension`).
pub const COMPANION_DIR: &str = "companion";
/// The companion's extension id: fixed by the `key` in its manifest
/// (`a`–`p` alphabet of the first 16 bytes of SHA-256 over the DER key), so
/// only pages under this id are herdr's own furniture (`state::is_dashboard_url`).
pub const COMPANION_EXTENSION_ID: &str = "jmegdddadjhcnkdfpmeeockadkdbfpop";
/// The companion worker's code version (`VERSION` in companion.js, the
/// manifest's `0.<n>.0`, `COMPANION_VERSION` in activity.mjs). Chrome keeps an
/// unpacked command-line extension's worker script for good — a manifest
/// version bump, a browser restart, `chrome.runtime.reload()` or
/// `importScripts` of a new URL do not refresh it; the sidecar's `Companion`
/// reports a stale worker at attach (`extension update pending`) and
/// `Companion.stopStaleWorker` retires it right before herdr closes the
/// browser (unregister + stop over a fresh page-target CDP session), so the
/// next start registers the new files; nothing on disk is deleted for it.
pub const COMPANION_VERSION: u32 = 11;
pub const RUNTIME_FILE: &str = "runtime.json";
pub const RUNTIME_VERSION: u32 = 1;
/// The playwright-core version `package.json` pins.
pub const PLAYWRIGHT_CORE_VERSION: &str = "1.63.0";

/// File name and content, in the order they are written.
pub const BROWSER_ASSETS: &[(&str, &str)] = &[
    (ENTRY, include_str!("assets/browser/host.mjs")),
    ("extract.mjs", include_str!("assets/browser/extract.mjs")),
    ("activity.mjs", include_str!("assets/browser/activity.mjs")),
    ("package.json", include_str!("assets/browser/package.json")),
    (
        "package-lock.json",
        include_str!("assets/browser/package-lock.json"),
    ),
    ("smoke.mjs", include_str!("assets/browser/smoke.mjs")),
    (
        "companion/manifest.json",
        include_str!("assets/browser/companion/manifest.json"),
    ),
    (
        "companion/sw.js",
        include_str!("assets/browser/companion/sw.js"),
    ),
    (
        "companion/companion.js",
        include_str!("assets/browser/companion/companion.js"),
    ),
    (
        "companion/newtab.html",
        include_str!("assets/browser/companion/newtab.html"),
    ),
    (
        "companion/newtab.js",
        include_str!("assets/browser/companion/newtab.js"),
    ),
    (
        "companion/dashboard.html",
        include_str!("assets/browser/companion/dashboard.html"),
    ),
];

/// SHA-256 over every embedded asset (name and content), hex.
pub fn assets_sha256() -> String {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST
        .get_or_init(|| {
            let mut hasher = Sha256::new();
            for (name, content) in BROWSER_ASSETS {
                hasher.update(name.as_bytes());
                hasher.update([0]);
                hasher.update(content.as_bytes());
                hasher.update([0]);
            }
            hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        })
        .clone()
}

pub fn runtime_path(host_dir: &Path) -> PathBuf {
    host_dir.join(RUNTIME_FILE)
}

pub fn read_runtime(host_dir: &Path) -> Option<BrowserRuntimeInfo> {
    let content = fs::read_to_string(runtime_path(host_dir)).ok()?;
    serde_json::from_str(&content).ok()
}

pub fn write_runtime(host_dir: &Path, runtime: &BrowserRuntimeInfo) -> io::Result<()> {
    fs::create_dir_all(host_dir)?;
    let path = runtime_path(host_dir);
    let tmp = host_dir.join(format!(".{RUNTIME_FILE}.tmp-{}", std::process::id()));
    let json = serde_json::to_string_pretty(runtime).map_err(io::Error::other)?;
    let result = fs::write(&tmp, json).and_then(|()| fs::rename(&tmp, &path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Install the assets under `host_dir`, writing only what is missing or
/// stale. Returns how many files were written. `node_modules` is untouched
/// (that is `npm ci`'s job, run by `herdr browser setup`).
pub fn install(host_dir: &Path) -> io::Result<usize> {
    fs::create_dir_all(host_dir)?;
    let mut written = 0;
    for (name, content) in BROWSER_ASSETS {
        let path = host_dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let current = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        if current.as_deref() == Some(content.as_bytes()) {
            continue;
        }
        let file = path
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default();
        let tmp = path.with_file_name(format!(".{file}.tmp-{}", std::process::id()));
        let result = fs::write(&tmp, content).and_then(|()| fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        written += 1;
    }
    if written > 0 {
        tracing::info!(
            event = "browser.assets.install",
            dir = %host_dir.display(),
            written,
            "browser sidecar assets installed"
        );
    }
    Ok(written)
}

/// Whether `npm ci` has produced the pinned playwright-core.
pub fn playwright_installed(host_dir: &Path) -> Option<String> {
    let package = host_dir
        .join("node_modules")
        .join("playwright-core")
        .join("package.json");
    let content = fs::read_to_string(package).ok()?;
    let value: serde_json::Value = serde_json::from_str(&content).ok()?;
    value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-browser-assets-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn assets_are_the_bundled_files_pinned_to_one_playwright() {
        let names: Vec<&str> = BROWSER_ASSETS.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "host.mjs",
                "extract.mjs",
                "activity.mjs",
                "package.json",
                "package-lock.json",
                "smoke.mjs",
                "companion/manifest.json",
                "companion/sw.js",
                "companion/companion.js",
                "companion/newtab.html",
                "companion/newtab.js",
                "companion/dashboard.html"
            ]
        );
        let manifest: serde_json::Value = serde_json::from_str(
            BROWSER_ASSETS
                .iter()
                .find(|(n, _)| *n == "companion/manifest.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(manifest["manifest_version"], 3);
        assert_eq!(
            manifest["permissions"],
            serde_json::json!(["tabs", "tabGroups", "alarms", "storage"])
        );
        assert_eq!(manifest["background"]["service_worker"], "sw.js");
        assert_eq!(manifest["chrome_url_overrides"]["newtab"], "newtab.html");
        let page = BROWSER_ASSETS
            .iter()
            .find(|(n, _)| *n == "companion/newtab.js")
            .unwrap()
            .1;
        assert!(
            !page.contains("innerHTML"),
            "the page renders untrusted text with textContent only"
        );
        // sw.js is the never-changing bootstrap; the worker's VERSION (in
        // companion.js) and the sidecar's COMPANION_VERSION move together.
        let bootstrap = BROWSER_ASSETS
            .iter()
            .find(|(n, _)| *n == "companion/sw.js")
            .unwrap()
            .1;
        assert!(
            bootstrap.contains("importScripts('companion.js')"),
            "sw.js imports the worker code"
        );
        let sw = BROWSER_ASSETS
            .iter()
            .find(|(n, _)| *n == "companion/companion.js")
            .unwrap()
            .1;
        let activity = BROWSER_ASSETS
            .iter()
            .find(|(n, _)| *n == "activity.mjs")
            .unwrap()
            .1;
        let after = |text: &str, marker: &str| -> u32 {
            let rest = &text[text.find(marker).expect(marker) + marker.len()..];
            rest.trim_start()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse()
                .unwrap()
        };
        assert_eq!(
            after(sw, "const VERSION ="),
            after(activity, "export const COMPANION_VERSION ="),
            "bump VERSION in companion/companion.js and COMPANION_VERSION in activity.mjs together"
        );
        assert_eq!(
            after(sw, "const VERSION ="),
            COMPANION_VERSION,
            "bump COMPANION_VERSION in browser_assets.rs with them (doctor prints it; the sidecar's stopStaleWorker retires an older worker)"
        );
        assert!(
            manifest["key"].as_str().is_some_and(|k| k.len() > 300),
            "the manifest pins the extension id with a public key"
        );
        // Chrome refreshes an unpacked extension's worker only on a manifest
        // version change: the manifest is 0.<VERSION>.0.
        assert_eq!(
            manifest["version"],
            format!("0.{}.0", after(sw, "const VERSION =")),
            "bump the manifest version with VERSION"
        );
        let package: serde_json::Value = serde_json::from_str(
            BROWSER_ASSETS
                .iter()
                .find(|(n, _)| *n == "package.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(
            package["dependencies"]["playwright-core"],
            PLAYWRIGHT_CORE_VERSION
        );
        let lock: serde_json::Value = serde_json::from_str(
            BROWSER_ASSETS
                .iter()
                .find(|(n, _)| *n == "package-lock.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(
            lock["packages"]["node_modules/playwright-core"]["version"],
            PLAYWRIGHT_CORE_VERSION
        );
        assert!(
            lock["packages"]["node_modules/playwright-core"]["integrity"]
                .as_str()
                .is_some_and(|s| s.starts_with("sha512-"))
        );
        let host = BROWSER_ASSETS[0].1;
        assert!(host.contains("connectOverCDP"));
        assert!(host.contains("noDefaults: true"));
        assert!(host.contains("host_protocol"));
        assert_eq!(assets_sha256().len(), 64);
    }

    /// The companion driver's JS-level regression check (scripts/test_browser_companion.mjs),
    /// when a node is around; skipped otherwise.
    #[test]
    fn the_extension_id_constant_matches_the_manifest_key() {
        use base64::Engine;
        let manifest = BROWSER_ASSETS
            .iter()
            .find(|(n, _)| *n == "companion/manifest.json")
            .unwrap()
            .1;
        let value: serde_json::Value = serde_json::from_str(manifest).unwrap();
        let key = value["key"].as_str().expect("the manifest pins a key");
        let der = base64::engine::general_purpose::STANDARD
            .decode(key)
            .unwrap();
        let digest = Sha256::digest(&der);
        let id: String = digest[..16]
            .iter()
            .flat_map(|byte| [byte >> 4, byte & 0x0f])
            .map(|nibble| (b'a' + nibble) as char)
            .collect();
        assert_eq!(id, COMPANION_EXTENSION_ID);
    }

    /// Run one of the JS-level checks under scripts/ with the node on PATH; skipped without one.
    fn run_node_check(script: &str) {
        run_node_check_with(script, &[]);
    }

    fn run_node_check_with(script: &str, envs: &[(&str, &str)]) {
        let node = std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("node"))
                .find(|candidate| candidate.is_file())
        });
        let Some(node) = node else {
            // the fork gate (HERDR_REQUIRE_BROWSER_TESTS=1) never lets these checks skip
            assert!(
                std::env::var("HERDR_REQUIRE_BROWSER_TESTS").as_deref() != Ok("1"),
                "node not on PATH and HERDR_REQUIRE_BROWSER_TESTS=1: {script} cannot run"
            );
            eprintln!("node not on PATH; {script} skipped");
            return;
        };
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join(script);
        let output = std::process::Command::new(node)
            .arg(&script)
            .envs(envs.iter().copied())
            .output()
            .expect("run node");
        assert!(
            output.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn companion_driver_survives_a_transient_worker_miss() {
        run_node_check("scripts/test_browser_companion.mjs");
    }

    /// The overlay's lifetime (the activity window, the calmer idle look, a
    /// navigation mid-window, dismiss on a gone pane), the cursor staying put
    /// and the group's activity mark (scripts/test_browser_overlay.mjs).
    #[test]
    fn activity_overlay_lives_for_the_window_and_marks_the_group() {
        run_node_check("scripts/test_browser_overlay.mjs");
    }

    /// Fork (companion browser): the control-page driver and the HTML view
    /// watches (scripts/test_browser_companion_host.mjs).
    #[test]
    fn companion_host_control_page_and_view_watches() {
        run_node_check("scripts/test_browser_companion_host.mjs");
    }

    /// Fork (companion browser): a shown page rewritten by an agent reloads
    /// keeping the reader's place (scroll anchor, inner scroll areas, fields,
    /// details, focus, selection) in a headless Chromium through the sidecar
    /// (scripts/test_browser_view_reload.mjs; skipped without playwright-core
    /// or a browser binary).
    #[test]
    fn fork_smoke_a_rewritten_shown_page_keeps_the_readers_place() {
        run_node_check("scripts/test_browser_view_reload.mjs");
    }

    /// Fork (sidecar health): cdp_ping fails within its budget on a DevTools connection that
    /// stops answering, closes are bounded, a stuck serial step does not hold the next, a
    /// crashed tab answers tab_crashed at once and navigate / reload revive it quietly, and
    /// the loopback DevTools websocket goes without permessage-deflate
    /// (scripts/test_browser_sidecar_health.mjs; a fake playwright-core, no browser).
    #[test]
    fn fork_smoke_the_sidecar_bounds_its_devtools_calls_and_fails_crashed_tabs_fast() {
        run_node_check("scripts/test_browser_sidecar_health.mjs");
    }

    /// The act's change report (an in-page modal, the title, the focus) and
    /// its action_timeout message (scripts/test_browser_tools.mjs; its
    /// headless-browser part runs by hand, not here).
    #[test]
    fn fork_smoke_the_act_reports_a_modal_and_tells_a_timeout_from_a_stale_ref() {
        run_node_check_with(
            "scripts/test_browser_tools.mjs",
            &[("HERDR_BROWSER_TOOLS_NO_BROWSER", "1")],
        );
    }

    #[test]
    fn install_writes_missing_then_only_stale_and_runtime_round_trips() {
        let dir = temp_dir("install");
        assert_eq!(install(&dir).unwrap(), BROWSER_ASSETS.len());
        assert_eq!(install(&dir).unwrap(), 0);
        fs::write(dir.join("extract.mjs"), "edited").unwrap();
        assert_eq!(install(&dir).unwrap(), 1);
        assert!(dir.join(COMPANION_DIR).join("sw.js").is_file());
        assert!(dir.join(COMPANION_DIR).join("manifest.json").is_file());
        assert!(dir.join(COMPANION_DIR).join("newtab.html").is_file());
        assert!(read_runtime(&dir).is_none());
        let runtime = BrowserRuntimeInfo {
            version: RUNTIME_VERSION,
            node: "/usr/bin/node".into(),
            node_version: Some("v22.14.0".into()),
            npm: None,
            playwright_core: Some(PLAYWRIGHT_CORE_VERSION.into()),
            assets_sha256: assets_sha256(),
            installed_at: 1,
        };
        write_runtime(&dir, &runtime).unwrap();
        assert_eq!(read_runtime(&dir), Some(runtime));
        assert!(playwright_installed(&dir).is_none());
        fs::create_dir_all(dir.join("node_modules/playwright-core")).unwrap();
        fs::write(
            dir.join("node_modules/playwright-core/package.json"),
            r#"{"version":"1.63.0"}"#,
        )
        .unwrap();
        assert_eq!(playwright_installed(&dir).as_deref(), Some("1.63.0"));
        let _ = fs::remove_dir_all(&dir);
    }
}
