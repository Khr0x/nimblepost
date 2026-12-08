use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub struct CollectionBase(PathBuf);

impl CollectionBase {
    pub fn new(profile: &Path) -> Self {
        Self(profile.join("collection-base.json"))
    }

    pub fn read(&self) -> Result<Option<PathBuf>, String> {
        match fs::read(&self.0) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| {
                "The collection base setting is invalid. Choose a folder in Settings.".into()
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!(
                "Could not read the collection base setting: {error}"
            )),
        }
    }

    pub fn set(&self, folder: Option<&Path>) -> Result<Option<PathBuf>, String> {
        let folder = folder.map(canonical_folder).transpose()?;
        let profile = self.0.parent().ok_or("Invalid profile directory.")?;
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(profile)?;
            let mut temp = tempfile::NamedTempFile::new_in(profile)?;
            serde_json::to_writer(&mut temp, &folder)?;
            temp.as_file().sync_all()?;
            temp.persist(&self.0).map_err(|error| error.error)?;
            #[cfg(unix)]
            fs::File::open(profile)?.sync_all()?;
            Ok(())
        };
        write().map_err(|error| format!("Could not save the collection base setting: {error}"))?;
        Ok(folder)
    }

    pub fn resolve(&self) -> Result<Option<PathBuf>, String> {
        let Some(folder) = self.read()? else {
            return Ok(None);
        };
        if canonical_folder(&folder).as_ref() != Ok(&folder) {
            return Err("The collection base folder changed or is unavailable. Choose it again in Settings.".into());
        }
        Ok(Some(folder))
    }
}

fn canonical_folder(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute()
        && let Ok(folder) = path.canonicalize()
        && folder.is_dir()
    {
        return Ok(folder);
    }
    Err("Choose an existing folder as the collection base.".into())
}
