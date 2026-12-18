//! Linux AppArmor profile generator & inspector for Chromium userns sandbox restrictions.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

use crate::ipc::instance_name;

pub const APPARMOR_DIR: &str = "/etc/apparmor.d";
pub const APPARMOR_ATTR: &str = "/proc/self/attr";
pub const APPARMOR_SCRIPT: &str = "scripts/pet_apparmor.sh";
pub const QT_PROFILE_SUFFIX: &str = "-qtwebengineprocess";
pub const USERNS_APPARMOR: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";
pub const UNCONFINED_APPARMOR: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_unconfined";

pub fn apparmor_quoted(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut escaped = String::with_capacity(raw.len() + 2);
    escaped.push('"');
    for ch in raw.chars() {
        if matches!(ch, '\\' | '"' | '*' | '?' | '[' | ']' | '{' | '}' | '^') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped.push('"');
    escaped
}

pub fn apparmor_script(root: &Path) -> PathBuf {
    let joined = root.join(APPARMOR_SCRIPT);
    fs::canonicalize(&joined).unwrap_or(joined)
}

/// Generate the AppArmor profile snippet for `openamika-pet` / `scripts/pet_apparmor.sh` and `process`.
pub fn apparmor_profile(process: &Path, root: &Path) -> String {
    let name = instance_name(root);
    let script_q = apparmor_quoted(&apparmor_script(root));
    let proc_q = apparmor_quoted(process);
    format!(
        "# OpenAmika: the user namespaces of Chromium's sandbox for her desktop pet window\n\
         abi <abi/4.0>,\n\
         include <tunables/global>\n\n\
         profile {name} {script_q} flags=(unconfined) {{\n  userns,\n}}\n\n\
         profile {name}{QT_PROFILE_SUFFIX} {proc_q} flags=(unconfined) {{\n  userns,\n}}\n"
    )
}

/// Check `/etc/apparmor.d` for `userns,` rules covering both `scripts/pet_apparmor.sh` and `process`.
pub fn apparmor_profile_installed(process: &Path, folder: &Path, root: &Path) -> bool {
    let needle_a = apparmor_quoted(&apparmor_script(root));
    let needle_b = apparmor_quoted(process);
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    let Ok(userns_re) = Regex::new(r"(?m)^\s*userns\s*,") else {
        return false;
    };
    let mut found_a = false;
    let mut found_b = false;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() > (1 << 16) {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if userns_re.is_match(&text) {
            found_a |= text.contains(&needle_a);
            found_b |= text.contains(&needle_b);
        }
    }
    found_a && found_b
}

/// Read current AppArmor label from `/proc/self/attr/apparmor/current` or `/proc/self/attr/current`.
pub fn apparmor_label(attr_dir: &Path) -> Option<String> {
    for candidate in [
        attr_dir.join("apparmor").join("current"),
        attr_dir.join("current"),
    ] {
        if let Ok(raw) = fs::read_to_string(candidate) {
            let trimmed = raw.trim_matches(['\0', '\n', ' ']);
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn label_profile(label: &str) -> String {
    if let Some((head, tail)) = label.rsplit_once(" (")
        && tail.ends_with(')')
    {
        return head.to_string();
    }
    label.to_string()
}

pub fn sysctl_flag(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_quoting_and_label_parsing() {
        assert_eq!(apparmor_quoted(Path::new("/a/b[1]/c")), "\"/a/b\\[1\\]/c\"");
        assert_eq!(
            label_profile("openamika-pet-deadbeef (unconfined)"),
            "openamika-pet-deadbeef"
        );
        let prof = apparmor_profile(Path::new("/usr/bin/chromium"), Path::new("/tmp"));
        assert!(prof.contains("abi <abi/4.0>,"));
        assert!(prof.contains("userns,"));
    }
}
