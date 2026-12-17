//! Store for the images of a room. The core only knows the ids.

use crate::platform::private_dir;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use konklave_core::{ImageId, Lang, human, message};
use std::hash::{DefaultHasher, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Claude does not accept larger images.
pub const MAX_BYTES: usize = 5 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Images {
    dir: PathBuf,
    shared: PathBuf,
}

impl Images {
    /// Only the hub knows `dir`, because images from private dialogs are stored there too. `shared` is open to
    /// all models of the room.
    pub fn open(dir: PathBuf, shared: PathBuf) -> Result<Self> {
        for path in [&dir, &shared] {
            private_dir(path)?;
        }
        Ok(Images { dir, shared })
    }

    /// Shared folder of the room.
    pub fn shared(&self) -> &Path {
        &self.shared
    }

    /// Puts an image into the shared folder. Not every program passes images from MCP tools on to its model as
    /// an image, but every one can open a file.
    pub fn share(&self, id: &str) -> Result<PathBuf> {
        let (_, bytes) = self.read(id)?;
        let to = self.shared.join(id);
        // Create a new file instead of overwriting: a model could have left a link to some other file
        // there.
        let _ = std::fs::remove_file(&to);
        let mut file = std::fs::File::create_new(&to).context("put the image into the shared folder")?;
        file.write_all(&bytes)?;
        Ok(to)
    }

    /// Like [`import`](Self::import), but only from the project and the shared folder. Otherwise the hub would
    /// read files for a model that the model's own restrictions deny it.
    pub fn import_for_model(&self, project: &Path, reference: &str, lang: Lang) -> Result<ImageId> {
        if self.path(reference).is_some() {
            return Ok(reference.to_owned());
        }
        let roots = [project, &self.shared];
        let found = roots.iter().find_map(|root| root.join(reference).canonicalize().ok());
        let file = found.with_context(|| message!(lang, "file.missing", file = reference))?;
        if !roots.iter().any(|root| root.canonicalize().is_ok_and(|root| file.starts_with(root))) {
            bail!(message!(lang, "file.outside", file = reference, shared = self.shared.display()));
        }
        self.import(project, &file.to_string_lossy(), lang)
    }

    /// Only accepts what looks like an image at the start of the file. An extension proves nothing.
    ///
    /// The reason for a refusal comes in the language `lang`: both the human and the models bring images.
    pub fn add(&self, bytes: &[u8], lang: Lang) -> Result<ImageId> {
        let kind = match bytes {
            [0x89, b'P', b'N', b'G', ..] => "png",
            [0xff, 0xd8, 0xff, ..] => "jpg",
            [b'G', b'I', b'F', b'8', ..] => "gif",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
            _ => bail!(message!(lang, "image.no_image")),
        };
        if bytes.len() > MAX_BYTES {
            bail!(message!(lang, "image.too_big", size = MAX_BYTES / 1024 / 1024));
        }
        // Same content, same id: whoever merely views an image does not create a second copy.
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        let id = format!("image-{:016x}.{kind}", hasher.finish());
        std::fs::write(self.dir.join(&id), bytes).with_context(|| message!(lang, "image.not_saved"))?;
        Ok(id)
    }

    fn add_base64(&self, data: &str) -> Result<ImageId> {
        let lang = Lang::default();
        self.add(&STANDARD.decode(data.trim()).with_context(|| message!(lang, "image.damaged"))?, lang)
    }

    /// Turns a path or an id into an id. The file is copied, so the room does not see later changes
    /// to it.
    pub fn import(&self, project: &Path, reference: &str, lang: Lang) -> Result<ImageId> {
        if self.path(reference).is_some() {
            return Ok(reference.to_owned());
        }
        let file = project.join(reference);
        let size =
            std::fs::metadata(&file).with_context(|| message!(lang, "file.missing", file = reference))?.len();
        if size > MAX_BYTES as u64 {
            bail!(message!(lang, "image.too_big", size = MAX_BYTES / 1024 / 1024));
        }
        let bytes = std::fs::read(&file).with_context(|| message!(lang, "file.unreadable", file = reference))?;
        self.add(&bytes, lang)
    }

    pub fn path(&self, id: &str) -> Option<PathBuf> {
        let valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
        let path = self.dir.join(id);
        // In older histories, the ids begin with "bild-".
        let known = ["image-", "bild-"].iter().any(|start| id.starts_with(start));
        (known && id.chars().all(valid) && path.is_file()).then_some(path)
    }

    /// Image type and content.
    pub fn read(&self, id: &str) -> Result<(&'static str, Vec<u8>)> {
        let path = self.path(id).with_context(|| human!("image.missing", id = id))?;
        let mime = match path.extension().and_then(|e| e.to_str()) {
            Some("png") => "image/png",
            Some("jpg") => "image/jpeg",
            Some("gif") => "image/gif",
            _ => "image/webp",
        };
        Ok((mime, std::fs::read(path)?))
    }

    pub fn base64(&self, id: &str) -> Result<(&'static str, String)> {
        let (mime, bytes) = self.read(id)?;
        Ok((mime, STANDARD.encode(bytes)))
    }

    /// Images from the result of a tool, in the format of MCP or of Anthropic.
    pub(crate) fn collect(&self, blocks: &serde_json::Value) -> Vec<ImageId> {
        let data = |b: &serde_json::Value| {
            let data =
                b["data"].as_str().or_else(|| b["source"]["data"].as_str()).filter(|_| b["type"] == "image")?;
            self.add_base64(data).inspect_err(|e| tracing::warn!("Image not taken over: {e:#}")).ok()
        };
        blocks.as_array().into_iter().flatten().filter_map(data).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LANG: Lang = Lang::En;

    #[test]
    fn only_real_images_get_in_and_only_stored_ones_get_out() {
        let dir = std::env::temp_dir().join(format!("konklave-images-{}", std::process::id()));
        let images = Images::open(dir.clone(), dir.join("shared")).unwrap();
        let png = b"\x89PNG\r\n\x1a\nrest";
        let id = images.add(png, LANG).unwrap();
        assert_eq!(images.read(&id).unwrap(), ("image/png", png.to_vec()));
        assert!(images.add(b"<svg onload=x>", LANG).is_err());
        assert!(images.add(&[png.as_slice(), &vec![0; MAX_BYTES]].concat(), LANG).is_err());
        std::fs::write(dir.join("secret.txt"), "x").unwrap();
        for bad in ["secret.txt", "../secret.txt", "image-/../secret.txt", "image-missing.png"] {
            assert!(images.path(bad).is_none(), "{bad}");
        }
        std::fs::write(dir.join("view.png"), png).unwrap();
        assert!(images.import(&dir, "view.png", LANG).unwrap().starts_with("image-"));
        std::fs::write(dir.join("bild-0.png"), png).unwrap();
        assert!(images.path("bild-0.png").is_some(), "an id from an older version");
        assert_eq!(images.import(&dir, &id, LANG).unwrap(), id);
        assert!(images.import(&dir, "secret.txt", LANG).is_err());
        let project = dir.join("project");
        std::fs::create_dir(&project).unwrap();
        for (file, allowed) in [("project/a.png", true), ("shared/b.png", true), ("view.png", false)] {
            std::fs::write(dir.join(file), png).unwrap();
            let taken = images.import_for_model(&project, dir.join(file).to_str().unwrap(), LANG);
            assert_eq!(taken.is_ok(), allowed, "{file}");
        }
        assert!(images.import_for_model(&project, "b.png", LANG).is_ok(), "the file name alone is enough");
        assert!(images.import_for_model(&project, "../view.png", LANG).is_err());

        #[cfg(unix)]
        {
            let victim = dir.join("secret.txt");
            std::os::unix::fs::symlink(&victim, images.shared().join(&id)).unwrap();
            assert_eq!(std::fs::read(images.share(&id).unwrap()).unwrap(), png);
            assert_eq!(std::fs::read(victim).unwrap(), b"x", "a link does not divert the hub");
        }

        let encoded = STANDARD.encode(png);
        let blocks = json!([{"type": "text", "text": "x"}, {"type": "image", "data": encoded},
                            {"type": "image", "source": {"type": "base64", "data": encoded}}]);
        assert_eq!(images.collect(&blocks), [id.clone(), id]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
