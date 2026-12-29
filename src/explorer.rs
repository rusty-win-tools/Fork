use anyhow::{Context, Result, ensure};
use std::path::Path;
use winreg::{RegKey, enums::*};

pub const KEY: &str = r"Software\Classes\Directory\shell\RustyFork";
const TITLE: &str = "Create a Rusty Fork…";

fn command(exe: &Path) -> Result<String> {
    let exe = exe
        .to_str()
        .context("Explorer needs a Unicode program path.")?;
    ensure!(
        !exe.contains(['"', '%']),
        "Move the program to a path without quotes or percent signs."
    );
    Ok(format!(r#""{exe}" --fork "%1""#))
}

pub fn integration(install: bool) -> Result<()> {
    let line = command(&std::env::current_exe()?)?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if install {
        let (key, state) = user.create_subkey(KEY)?;
        ensure!(
            matches!(state, REG_CREATED_NEW_KEY),
            "The menu key already exists. No changes made."
        );
        let (verb, created) = key.create_subkey("command")?;
        ensure!(
            matches!(created, REG_CREATED_NEW_KEY),
            "Existing command left unchanged."
        );
        verb.set_value("", &line)?;
        key.set_value("", &TITLE)?;
    } else {
        let key = user.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE)?;
        let verb = key.open_subkey("command")?;
        let parent_info = key.query_info()?;
        let child_info = verb.query_info()?;
        ensure!(
            parent_info.sub_keys == 1
                && parent_info.values == 1
                && child_info.values == 1
                && child_info.sub_keys == 0
                && key.get_value::<String, _>("")? == TITLE
                && verb.get_value::<String, _>("")? == line,
            "This menu is not owned by this installation or has been modified. No changes made."
        );
        drop(verb);
        key.delete_subkey("command")?;
        drop(key);
        user.delete_subkey(KEY)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_command_quotes_the_program_and_the_selected_folder() {
        assert_eq!(
            command(Path::new(r"Rusty Tools\Fork.exe")).unwrap(),
            r#""Rusty Tools\Fork.exe" --fork "%1""#
        );
        assert!(command(Path::new(r"%1\Fork.exe")).is_err());
    }
}
