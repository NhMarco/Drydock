//! Local service preferences are not immutable release assets.
use std::io::{ErrorKind, Read};
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, Value};

use super::ServiceError;
use crate::{cloud, safe_path::WriteRoot};

pub(super) const NAME: &str = "opensteamtool.toml";

pub(super) fn is_config(name: &str) -> bool {
    name.eq_ignore_ascii_case(NAME)
}

pub(super) fn is_ost(name: &str) -> bool {
    name.eq_ignore_ascii_case("OpenSteamTool.dll") || is_config(name)
}

/// None means the settings already match. Avoid rewriting the file and triggering
/// the service's file watcher on every startup.
pub(super) fn merged(root: &Path) -> Result<Option<Vec<u8>>, ServiceError> {
    merged_for(root, cloud::config_dir().as_deref())
}

fn merged_for(root: &Path, config_dir: Option<&Path>) -> Result<Option<Vec<u8>>, ServiceError> {
    let scope = WriteRoot::new(root)?;
    let path = root.join(NAME);
    scope.ensure_unlinked(&path)?;
    let mut existing = String::new();
    match scope.open_read(&path) {
        Ok(mut file) => {
            file.read_to_string(&mut existing)?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let cloud = config_dir.is_some_and(|dir| cloud::redirect_ready(root, dir));
    merge_text(&existing, root, cloud)
}

fn merge_text(existing: &str, root: &Path, cloud: bool) -> Result<Option<Vec<u8>>, ServiceError> {
    let input = existing.trim_start_matches('\u{feff}');
    let mut doc = input.parse::<DocumentMut>().map_err(|error| {
        // Do not put potentially private TOML contents in a UI error or a log.
        let line = error.span().map_or(1, |s| {
            input.as_bytes()[..s.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                + 1
        });
        ServiceError::InvalidConfiguration(format!("invalid TOML near line {line}"))
    })?;
    // Preserve a custom library path without opting a different DLL into cloud access.
    let cloud = cloud
        && doc
            .get("cloud")
            .and_then(|s| s.get("library"))
            .is_none_or(|item| {
                item.as_str()
                    .is_some_and(|path| root.join(path) == cloud::dll_path(root))
            });
    let mut changed = false;
    for (name, enabled) in [("donate", false), ("update", false), ("cloud", cloud)] {
        let section = doc.entry(name).or_insert(Item::Table(Table::new()));
        let table = section
            .as_table_like_mut()
            .ok_or_else(|| ServiceError::InvalidConfiguration(format!("expected a [{name}] table")))?;
        if table.get("enabled").and_then(Item::as_bool) == Some(enabled) {
            continue;
        }
        let mut flag = Value::from(enabled);
        if let Some(item) = table.get_mut("enabled") {
            let previous = item
                .as_value()
                .filter(|v| !v.is_inline_table() && !v.is_array())
                .ok_or_else(|| ServiceError::InvalidConfiguration(format!("invalid {name}.enabled")))?;
            *flag.decor_mut() = previous.decor().clone();
            *item = Item::Value(flag);
        } else {
            table.insert("enabled", Item::Value(flag));
        }
        changed = true;
    }
    if !changed {
        return Ok(None);
    }
    let mut output = doc.to_string();
    if existing.starts_with('\u{feff}') {
        output.insert(0, '\u{feff}');
    }
    if existing.contains("\r\n") {
        output = output.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Ok(Some(output.into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge_text(existing: &str, cloud: bool) -> Result<Option<Vec<u8>>, ServiceError> {
        super::merge_text(existing, Path::new("steam"), cloud)
    }

    #[test]
    fn cloud_follows_the_saved_provider_and_the_installed_library() {
        use std::fs;
        let steam = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = steam.path();
        let file = root.join(NAME);
        let sync = || {
            if let Some(bytes) = merged_for(root, Some(dir.path())).unwrap() {
                fs::write(&file, bytes).unwrap();
            }
            fs::read_to_string(&file).unwrap().parse::<DocumentMut>().unwrap()
        };
        let dll = vec![0; 256 * 1024];
        cloud::deploy_dll(root, &dll).unwrap();
        assert_eq!(sync()["cloud"]["enabled"].as_bool(), Some(false));
        fs::write(
            dir.path().join("config.json"),
            r#"{"provider":"folder","drydock_provider":"folder","sync_path":"saved"}"#,
        )
        .unwrap();
        assert_eq!(sync()["cloud"]["enabled"].as_bool(), Some(true));
        cloud::remove_dll(root).unwrap();
        assert_eq!(sync()["cloud"]["enabled"].as_bool(), Some(false));
        cloud::deploy_dll(root, &dll).unwrap();
        fs::write(&file, "[cloud]\nlibrary='other.dll'\nenabled=true").unwrap();
        let doc = sync();
        assert_eq!(doc["cloud"]["library"].as_str(), Some("other.dll"));
        assert_eq!(doc["cloud"]["enabled"].as_bool(), Some(false));
    }

    #[test]
    fn merges_dotted_inline_and_regular_tables_without_losing_preferences() {
        let input = "\u{feff}# saved\r\ndonate.enabled = true # privacy\r\nupdate = { enabled = true, other = 7 }\r\n[cloud]\r\nlibrary = 'cloud_redirect.dll'\r\n[lua]\r\npaths = ['user']\r\n[[custom]]\r\nname = 'test'\r\n";
        let output = String::from_utf8(merge_text(input, false).unwrap().unwrap()).unwrap();
        assert!(output.starts_with("\u{feff}# saved\r\n"));
        assert!(output.contains("false # privacy"));
        assert!(output.contains("paths = ['user']"));
        let doc = output
            .trim_start_matches('\u{feff}')
            .parse::<DocumentMut>()
            .unwrap();
        for key in ["donate", "update", "cloud"] {
            assert_eq!(doc[key]["enabled"].as_bool(), Some(false));
        }
        assert_eq!(doc["update"]["other"].as_integer(), Some(7));
        assert_eq!(doc["custom"][0]["name"].as_str(), Some("test"));
        assert!(merge_text(&output, false).unwrap().is_none());
        let enabled = String::from_utf8(merge_text(&output, true).unwrap().unwrap()).unwrap();
        assert!(enabled.contains("library = 'cloud_redirect.dll'"));
        assert!(merge_text(&enabled, true).unwrap().is_none());
        assert_eq!(merge_text(&enabled, false).unwrap().unwrap(), output.as_bytes());
    }

    #[test]
    fn malformed_or_ambiguous_preferences_are_never_discarded() {
        for input in [
            "[cloud",
            "update = 42",
            "[[donate]]",
            "[cloud.enabled]\ncustom = 1",
        ] {
            assert!(matches!(
                merge_text(input, false),
                Err(ServiceError::InvalidConfiguration(_))
            ));
        }
    }
}
