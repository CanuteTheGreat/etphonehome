use crate::{app::ProfileForm, views::profiles::form_to_profile};
use etphonehome_common::{Config, Profile};
use std::{fs, path::Path};
use toml_edit::{ArrayOfTables, DocumentMut, Item};

pub fn save(path: &Path, original: Option<&str>, profile: &Profile) -> Result<(), String> {
    if let Some(problem) = profile.filter.wire_problem() {
        return Err(problem);
    }
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let output =
        edit(&raw, original, profile).ok_or("Cannot update profile in this configuration")?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    Config::save_document(path, &output).map_err(|e| e.to_string())
}

// Never include parser diagnostics in the GUI: they can quote secret values.
fn edit(raw: &str, original: Option<&str>, profile: &Profile) -> Option<String> {
    let config: Config = toml::from_str(raw).ok()?;
    let mut doc = raw.parse::<DocumentMut>().ok()?;
    if doc
        .get("profiles")
        .and_then(Item::as_array)
        .is_some_and(|a| a.is_empty())
    {
        doc.remove("profiles");
    }
    let profiles = doc
        .entry("profiles")
        .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()?;
    let name = original.unwrap_or(&profile.name);
    let index = config.profiles.iter().position(|p| p.name == name);
    let mut updated = toml_edit::ser::to_document(profile).ok()?;
    // Profile skips disabled empty filters, even when mode or logging changed.
    updated["filter"] = Item::Table(
        toml_edit::ser::to_document(&profile.filter)
            .ok()?
            .into_table(),
    );
    if let Some(i) = index {
        let old = &config.profiles[i];
        let table = profiles.get_mut(i)?;
        // Compare with what the form originally showed, including its default port/host.
        if old.connection_type != profile.connection_type
            && profile.connection_type == etphonehome_common::ConnectionType::Usb
        {
            table.remove("token");
        }
        let baseline = form_to_profile(&ProfileForm::from_profile(old));

        let before = toml::Value::try_from(&baseline).ok()?;
        let after = toml::Value::try_from(profile).ok()?;
        for key in [
            "name",
            "type",
            "description",
            "host",
            "port",
            "address",
            "token",
        ] {
            if before.get(key) != after.get(key) {
                if let Some(value) = updated.remove(key) {
                    table.insert(key, value);
                } else {
                    table.remove(key);
                }
            }
        }
        if toml::Value::try_from(&old.filter).ok()?
            != toml::Value::try_from(&profile.filter).ok()?
        {
            let mut filter = updated.remove("filter")?;
            if let Some(previous) = table.get("filter").and_then(Item::as_table) {
                let next = filter.as_table_mut()?;
                if let Some(pos) = previous.position() {
                    next.set_position(pos);
                }
                *next.decor_mut() = previous.decor().clone();
                for (key, value) in previous.iter() {
                    if !next.contains_key(key) {
                        next.insert(key, value.clone());
                    }
                }
            }
            table.insert("filter", filter);
        }
    } else {
        profiles.push(updated.into_table());
    }
    Some(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::{apply, status, Edit::*, Field};
    #[test]
    fn rules_roundtrip_toml_other_keys_unchanged_no_secrets_in_ui() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let prefix="# keep\n[auth]\nwifi_token = 'GLOBAL_SENTINEL'\n\n[[profiles]]\nname='one'\ntype = 'wifi'\ntoken   = 'PAIR_SENTINEL' # private\ncustom = 42\n\n";
        let suffix="\n# next phone\n[[profiles]]\nname='two'\ntype='usb'\n[profiles.filter]\nenabled=false\n[gui]\ndark_mode=true # keep\n";
        fs::write(
            &path,
            format!("{prefix}[profiles.filter]\nenabled=false\n{suffix}"),
        )
        .unwrap();
        let old = Config::load(&path).unwrap().profiles.remove(0);
        let mut form = ProfileForm::from_profile(&old);
        assert!(form.token.is_empty());
        for change in [
            Toggle,
            Add,
            Rule(0, Field::Id("dns".into())),
            Rule(0, Field::DestinationPort("53".into())),
            Rule(0, Field::Enabled),
        ] {
            apply(&mut form.filter, change);
        }
        let mut p = form_to_profile(&form);
        assert!(!format!("{p:?} {}", status(&p.filter).0).contains("SENTINEL"));
        save(&path, Some("one"), &p).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(
            after.starts_with(prefix) && after.ends_with(suffix),
            "{after}"
        );
        let loaded = Config::load(&path).unwrap();
        assert_eq!(
            toml::Value::try_from(&loaded.profiles[0].filter).unwrap(),
            toml::Value::try_from(&p.filter).unwrap()
        );
        p.filter.rules[0].dest_port = Some("invalid".into());
        assert!(save(&path, Some("one"), &p).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), after);
    }
}
