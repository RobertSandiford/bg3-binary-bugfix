//! Which mod a file belongs to.

/// The folder of the mod that a path such as `Mods/Some Mod/Localization/English/english.xml` is in.
/// `subfolder` is the folder directly inside the mod's, here `Localization`.
pub fn mod_folder<'a>(path: &'a str, subfolder: &str) -> Option<&'a str> {
    let mut folders = path.split(['/', '\\']).rev();
    folders.find(|folder| folder.eq_ignore_ascii_case(subfolder))?;
    let mod_folder = folders.next()?;
    folders.next()?.eq_ignore_ascii_case("Mods").then_some(mod_folder)
}

/// The popup's line for the mod, or nothing if the file is not in a mod's folder.
pub fn mod_line(path: &str, subfolder: &str) -> String {
    mod_folder(path, subfolder).map(|folder| format!("Mod: {folder}\n")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mod_is_the_folder_that_holds_the_subfolder() {
        let localization = |path| mod_folder(path, "Localization");
        assert_eq!(localization("Mods/Some Mod/Localization/English/english.xml"), Some("Some Mod"));
        assert_eq!(localization(r"D:\Mods\Game\Data\Mods\Some Mod\Localization\English\a.xml"), Some("Some Mod"));
        assert_eq!(localization("Data/Localization/English/english.xml"), None);
        assert_eq!(localization("english.xml"), None);
        assert_eq!(mod_folder("Mods/Some Mod/Scripts/thoth/helpers/a.khn", "Scripts"), Some("Some Mod"));
        assert_eq!(mod_folder("Data/Scripts/thoth/helpers/a.khn", "Scripts"), None);
    }
}
