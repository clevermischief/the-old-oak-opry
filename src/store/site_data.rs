//! Agent-owned journal beside this pool's profile. Never read a browser database.
use serde::{Serialize, de::DeserializeOwned};
use std::{fs, io, path::Path};

pub(crate) fn load<T: DeserializeOwned>() -> io::Result<Option<T>> {
    match fs::File::open("/profile/.opry-sites") {
        Ok(file) => {
            if file.metadata()?.len() > 65536 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(Some(serde_json::from_reader(file)?))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn save(value: &impl Serialize) -> io::Result<()> {
    save_at(Path::new("/profile"), ".opry-sites", value)
}

pub(crate) fn save_at(dir: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let tmp = dir.join(format!(".opry-sites-{:016x}", getrandom::u64().map_err(io::Error::other)?));
    let bytes = serde_json::to_vec(value)?;
    super::write_private(&tmp, &bytes)?;
    fs::rename(tmp, dir.join(name))?;
    fs::File::open(dir)?.sync_all()
}
