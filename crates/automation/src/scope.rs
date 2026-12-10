// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Filesystem services and command policy for the local MCP process.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use lantern_film_engine::{FsServices, Services};
use serde_json::{Value, json};

use crate::AutomationError;

#[derive(Clone)]
pub struct ProjectScope {
    read: PathBuf,
    read_alias: PathBuf,
    write: PathBuf,
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn directory(name: &str) -> io::Result<PathBuf> {
    if name.is_empty() {
        return Err(denied("an existing project directory is required"));
    }
    let path = Path::new(name).canonicalize()?;
    if !path.is_dir() || path.parent().is_none() {
        return Err(denied("a project root must be an existing directory below the filesystem root"));
    }
    Ok(path)
}

#[cfg(windows)]
fn display_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

#[cfg(not(windows))]
fn display_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
fn single_link(path: &Path, _: &std::fs::Metadata) -> io::Result<bool> {
    let handle = winapi_util::Handle::from_path(path)?;
    Ok(winapi_util::file::information(handle)?.number_of_links() == 1)
}

#[cfg(unix)]
fn single_link(_: &Path, metadata: &std::fs::Metadata) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(metadata.nlink() == 1)
}

#[cfg(not(any(windows, unix)))]
fn single_link(_: &Path, _: &std::fs::Metadata) -> io::Result<bool> {
    Err(denied("this platform cannot verify project file link counts"))
}

impl ProjectScope {
    pub fn new(read: &str, write: &str) -> io::Result<Self> {
        let read = directory(read)?;
        let write = directory(write)?;
        if !write.starts_with(&read) {
            return Err(denied("the write root must be inside the read root"));
        }
        let read_alias = display_path(&read);
        Ok(Self { read, read_alias, write })
    }

    fn input(&self, raw: &str) -> io::Result<PathBuf> {
        let path = Path::new(raw);
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.read).or_else(|_| path.strip_prefix(&self.read_alias)).map_err(|_| denied("outside the MCP project read root"))?
        } else {
            path
        };
        if raw.is_empty()
            || relative.components().any(|component| match component {
                Component::Normal(part) => cfg!(windows) && part.to_string_lossy().contains(':'),
                Component::CurDir => false,
                _ => true,
            })
        {
            return Err(denied("invalid project path; parent traversal and drive-relative paths are denied"));
        }
        Ok(self.read.join(relative))
    }

    fn resolve(&self, raw: &str, write: bool) -> io::Result<PathBuf> {
        let path = self.input(raw)?;
        let root = if write { &self.write } else { &self.read };
        if !path.starts_with(root) || (write && path == *root) {
            return Err(denied("outside the MCP project write root"));
        }
        let relative = path.strip_prefix(&self.read).map_err(|_| denied("outside the MCP project read root"))?;
        let mut checked = self.read.clone();
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            checked.push(component);
            let final_part = components.peek().is_none();
            match std::fs::symlink_metadata(&checked) {
                Ok(metadata) if is_link(&metadata) => return Err(denied("links and reparse points are denied in project paths")),
                Ok(metadata) if write && final_part && !metadata.is_file() => return Err(denied("a regular project output file is required")),
                Ok(metadata) => {
                    if final_part && metadata.is_file() && !single_link(&checked, &metadata)? {
                        return Err(denied("hard-linked files are denied in project paths"));
                    }
                }
                Err(error) if write && final_part && error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(path)
    }

    /// Vetted commands. Avoid accepting whole namespaces, whose future additions might do I/O.
    pub(crate) fn allows(id: &str) -> bool {
        matches!(
            id,
            "command.list"
                | "project.inspect"
                | "sequence.inspect"
                | "sequence.settings"
                | "file.newProject"
                | "file.openDemoProject"
                | "file.newSequence"
                | "file.newVerticalSequence"
                | "file.newSequenceFromClip"
                | "file.newBin"
                | "file.newColorMatte"
                | "file.open"
                | "file.import"
                | "file.save"
                | "file.saveAs"
                | "file.saveCopy"
                | "file.exportMedia"
                | "captions.import"
                | "captions.export"
                | "captions.list"
                | "captions.newTrack"
                | "captions.add"
                | "captions.setText"
                | "captions.setTimes"
                | "captions.setStyle"
                | "captions.styleVertical"
                | "captions.delete"
                | "captions.split"
                | "captions.merge"
                | "timeline.place"
                | "timeline.trim"
                | "timeline.razor"
                | "timeline.select"
                | "sequence.addEdit"
                | "sequence.addEditAllTracks"
                | "sequence.extract"
                | "sequence.applyVideoTransition"
                | "clip.audioGain"
                | "graphics.newText"
                | "effects.apply"
                | "effects.setParam"
                | "markers.markIn"
                | "markers.markOut"
                | "playhead.set"
                | "edit.selectAll"
                | "edit.deselectAll"
                | "edit.undo"
                | "edit.redo"
                | "jobs.list"
                | "jobs.cancel"
        )
    }

    pub(crate) fn prepare(&self, id: &str, params: &mut Value) -> Result<(), AutomationError> {
        let invalid = |reason: &str| AutomationError::BadRequest(format!("{id}: {reason}"));
        if !Self::allows(id) {
            return Err(invalid("command is unavailable with project-scoped MCP"));
        }
        let path = |value: &Value, write| -> Result<Value, AutomationError> {
            let raw = value.as_str().ok_or_else(|| invalid("a file path string is required"))?;
            self.resolve(raw, write).map(|p| json!(p)).map_err(|e| invalid(&e.to_string()))
        };
        match id {
            "file.import" => {
                let verify = |value: &Value| -> Result<Value, AutomationError> {
                    let path = path(value, false)?;
                    let name = Path::new(path.as_str().unwrap_or_default());
                    if !lantern_film_media::is_importable(name) {
                        return Err(invalid("use supported media files or captions.import for captions"));
                    }
                    Ok(path)
                };
                if let Some(paths) = params.get_mut("paths") {
                    let values = paths.as_array().ok_or_else(|| invalid("paths must be an array"))?;
                    *paths = Value::Array(values.iter().map(verify).collect::<Result<_, _>>()?);
                } else {
                    params["path"] = verify(&params["path"])?;
                }
            }
            "file.open" | "captions.import" => params["path"] = path(&params["path"], false)?,
            "file.save" if params.get("path").is_none() => {}
            "file.save" | "file.saveAs" | "file.saveCopy" | "captions.export" => params["path"] = path(&params["path"], true)?,
            "file.exportMedia" => {
                let output = path(&params["path"], true)?;
                let mp4 = Path::new(output.as_str().unwrap_or_default()).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"));
                if !mp4 || params.get("settings").is_some() || params.get("format").is_some_and(|f| f.as_str() != Some("h264")) {
                    return Err(invalid("project-scoped exports use H.264 MP4 and flat settings"));
                }
                params["path"] = output;
                params["format"] = json!("h264");
                params["hardwareEncoding"] = json!("off");
            }
            _ => {}
        }
        Ok(())
    }
}

impl Services for ProjectScope {
    fn read_file(&self, path: &str) -> io::Result<Vec<u8>> {
        FsServices.read_file(&self.resolve(path, false)?.to_string_lossy())
    }

    fn read_file_bounded(&self, path: &str, max: u64) -> io::Result<Vec<u8>> {
        FsServices.read_file_bounded(&self.resolve(path, false)?.to_string_lossy(), max)
    }

    fn file_size(&self, path: &str) -> io::Result<u64> {
        FsServices.file_size(&self.resolve(path, false)?.to_string_lossy())
    }

    fn read_range(&self, path: &str, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        FsServices.read_range(&self.resolve(path, false)?.to_string_lossy(), offset, len)
    }

    fn reader(&self, path: &str) -> Option<io::Result<lantern_film_media::SharedReader>> {
        match self.resolve(path, false) {
            Ok(p) => FsServices.reader(&p.to_string_lossy()),
            Err(e) => Some(Err(e)),
        }
    }

    fn file_loader(&self) -> Option<lantern_film_media::sequence::FrameLoader> {
        let scope = self.clone();
        Some(Arc::new(move |path| scope.read_file(path)))
    }

    fn list_dir(&self, path: &str) -> Option<io::Result<Vec<String>>> {
        match self.resolve(path, false) {
            Ok(p) => FsServices.list_dir(&p.to_string_lossy()),
            Err(e) => Some(Err(e)),
        }
    }

    fn write_file(&self, path: &str, data: &[u8]) -> io::Result<()> {
        FsServices.write_file(&self.resolve(path, true)?.to_string_lossy(), data)
    }

    fn export_in_memory(&self) -> bool {
        true
    }

    fn native_project_io(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reopening_a_dirty_project_preserves_unsaved_captions() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_str().unwrap();
        std::fs::write(root.path().join("input.srt"), b"1\n00:00:00,000 --> 00:00:01,000\nPilot caption\n").unwrap();
        let mcp = crate::LanternFilmMcp::scoped(ProjectScope::new(path, path).unwrap());
        mcp.run("file.newVerticalSequence", json!({})).await.unwrap();
        mcp.run("file.saveAs", json!({"path": "project.fcproj"})).await.unwrap();
        mcp.run("captions.import", json!({"path": "input.srt"})).await.unwrap();

        assert!(mcp.run("file.open", json!({"path": "project.fcproj"})).await.is_err());
        mcp.run("file.save", json!({})).await.unwrap();
        mcp.run("file.open", json!({"path": "project.fcproj"})).await.unwrap();
        mcp.run("captions.export", json!({"path": "verified.srt"})).await.unwrap();
        assert!(std::fs::read_to_string(root.path().join("verified.srt")).unwrap().contains("Pilot caption"));
    }

    #[tokio::test]
    async fn real_commands_can_read_and_write_only_their_project() {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("project");
        let output = root.join("out");
        std::fs::create_dir_all(&output).unwrap();
        let caption = b"1\n00:00:00,000 --> 00:00:01,000\nTest\n";
        let outside = sandbox.path().join("outside.srt");
        std::fs::write(root.join("inside.srt"), caption).unwrap();
        std::fs::write(&outside, caption).unwrap();
        let mcp = crate::LanternFilmMcp::scoped(ProjectScope::new(root.to_str().unwrap(), output.to_str().unwrap()).unwrap());
        mcp.run("file.newVerticalSequence", json!({})).await.unwrap();
        mcp.run("captions.import", json!({"path": "inside.srt"})).await.unwrap();
        for path in [outside.to_str().unwrap(), "../outside.srt"] {
            assert!(mcp.run("captions.import", json!({"path": path})).await.is_err());
        }
        assert!(mcp.run("captions.export", json!({"path": "forbidden.srt"})).await.is_err());
        assert!(mcp.run("lut.export", json!({"path": outside})).await.is_err());
        let alias = output.join("alias.srt");
        std::fs::hard_link(&outside, &alias).unwrap();
        assert!(mcp.run("captions.import", json!({"path": "out/alias.srt"})).await.is_err());
        assert!(mcp.run("captions.export", json!({"path": "out/alias.srt"})).await.is_err());
        mcp.run("captions.export", json!({"path": "out/saved.srt"})).await.unwrap();
        mcp.run("file.saveAs", json!({"path": "out/test.fcproj"})).await.unwrap();
        mcp.run("file.open", json!({"path": "out/test.fcproj"})).await.unwrap();
        assert!(output.join("saved.srt").is_file());
        assert_eq!(std::fs::read(outside).unwrap(), caption);
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_the_project_are_not_followed() {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let outside = sandbox.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("original.srt"), "outside").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        let scope = ProjectScope::new(root.to_str().unwrap(), root.to_str().unwrap()).unwrap();
        assert!(scope.read_file("linked/original.srt").is_err());
        assert!(scope.write_file("linked/new.srt", b"blocked").is_err());
        assert!(!outside.join("new.srt").exists());
    }
}
