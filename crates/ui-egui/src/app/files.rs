// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::{EXPORT_SAVE_DIALOGS, FileDialog, LanternFilmApp, Value, json, panels};

impl LanternFilmApp {
    // ---------------------------------------------------------------- files

    /// Open a project after any unsaved-changes prompt has been answered.
    pub fn open_project(&mut self, path: &str, edit_after_open: bool) -> Result<Value, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let wake = self.frames.repaint_on_completion();
            let pending = lantern_film_engine::commands::start_project_open(&mut self.session, path.to_owned(), wake)
                .map_err(|e| e.to_string())?;
            let id = pending.job_id();
            self.project_open = Some((pending, edit_after_open));
            Ok(json!({"job": id}))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let result = self.session.execute("file.open", json!({"path": path})).map_err(|e| e.to_string())?;
            if edit_after_open {
                self.ui.mode = crate::state::Mode::Edit;
            }
            Ok(result)
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn poll_project_open(&mut self) {
        let Some((pending, edit_after_open)) = &self.project_open else { return };
        let Some(result) = pending.poll(&mut self.session) else { return };
        let edit_after_open = *edit_after_open;
        self.project_open = None;
        match result {
            Ok(_) if edit_after_open => self.ui.mode = crate::state::Mode::Edit,
            Ok(_) => {}
            Err(error) => self.status(error.to_string()),
        }
    }

    /// Destination of imports started from the currently shown Project panel view.
    pub fn import_bin(&self) -> lantern_film_project::BinId {
        panels::project::view_of(self, panels::project::shown_inst(self)).bin
    }

    pub fn file_dialog(&mut self, id: &str, params: &Value) -> Result<Value, String> {
        match id {
            "file.import" => {
                let exts: Vec<&str> = lantern_film_media::VIDEO_EXTENSIONS
                    .iter()
                    .chain(lantern_film_media::AUDIO_EXTENSIONS)
                    .chain(lantern_film_media::STILL_EXTENSIONS)
                    .chain(&["srt", "vtt", "scc", "edl", "xml", "fcpxml", "otio", "aaf", "omf", "prproj"])
                    .chain(lantern_film_engine::presets::PRESET_IMPORT_EXTENSIONS)
                    .copied()
                    .collect();
                let bin = params.get("bin").cloned();
                self.pick(FileDialog::open_files(&exts), move |app, paths| {
                    if paths.is_empty() {
                        return Ok(Value::Null);
                    }
                    let bin = bin.unwrap_or_else(|| json!(app.import_bin().0));
                    let r = app.session.execute("file.import", json!({"paths": paths, "bin": bin})).map_err(|e| e.to_string());
                    if let Ok(v) = &r {
                        if let Some(errs) = v.get("errors").and_then(Value::as_array)
                            && !errs.is_empty()
                        {
                            app.ui.status = errs.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ");
                        } else if let Some(warnings) = v.get("warnings").and_then(Value::as_array).filter(|w| !w.is_empty()) {
                            app.ui.status = warnings.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ");
                        } else if v.get("documents").and_then(Value::as_array).is_some_and(|docs| {
                            docs.iter().any(|doc| doc["format"] == "PRPROJ" && doc["report"].as_array().is_some_and(|notes| !notes.is_empty()))
                        }) {
                            app.ui.status = tl!("Import finished with warnings. See Events.").into();
                        } else if let Some(presets) = v.get("presets").and_then(Value::as_array)
                            && !presets.is_empty()
                        {
                            if !app.ui.expanded_fx.contains(&"Presets".to_string()) {
                                app.ui.expanded_fx.push("Presets".to_string());
                            }
                            app.ui.status = tlf!("Imported {n} preset(s)", n = presets.len());
                        }
                    }
                    r
                })
            }
            // File ▸ Import with Image Sequence: choose the first numbered still
            "file.importImageSequence" => self.pick(FileDialog::open_files(lantern_film_media::STILL_EXTENSIONS), |app, paths| {
                let Some(path) = paths.into_iter().next() else { return Ok(Value::Null) };
                let r = app.session.execute("file.importImageSequence", json!({"path": path})).map_err(|e| e.to_string());
                if let Err(e) = &r {
                    app.ui.status = e.clone();
                }
                r
            }),
            "file.saveAs" | "file.save" | "file.saveCopy" => {
                let suggested =
                    if id == "file.saveCopy" { format!("{} copy.lfilm", self.session.project.name) } else { format!("{}.lfilm", self.session.project.name) };
                let cmd = if id == "file.saveCopy" { "file.saveCopy" } else { "file.saveAs" };
                self.pick(FileDialog::SaveProject { name: suggested }, move |app, paths| {
                    let Some(path) = paths.into_iter().next() else { return Ok(Value::Null) };
                    let r = app.session.execute(cmd, json!({"path": path})).map_err(|e| e.to_string());
                    match &r {
                        Ok(_) => crate::menus::saved_status(app, cmd, &path),
                        Err(e) => app.ui.status = e.clone(),
                    }
                    r
                })
            }
            "file.open" => self.pick(FileDialog::OpenProject, |app, paths| {
                let Some(path) = paths.into_iter().next() else { return Ok(Value::Null) };
                if let Some(asked) = crate::panels::clip_dialogs::ask_before_open(app, &path) {
                    return asked;
                }
                app.open_project(&path, false)
            }),
            "graphics.newFromFile" => {
                let exts: Vec<&str> = lantern_film_media::STILL_EXTENSIONS.iter().chain(lantern_film_media::VIDEO_EXTENSIONS).copied().collect();
                self.pick(FileDialog::open_files(&exts), |app, paths| {
                    let Some(path) = paths.into_iter().next() else { return Ok(Value::Null) };
                    app.session.execute("graphics.newFromFile", json!({"path": path})).map_err(|e| e.to_string())
                })
            }
            "captions.import" => self.pick(FileDialog::open_files(&["srt", "vtt", "scc", "mcc", "stl", "ttml", "dfxp", "xml"]), |app, paths| {
                let Some(path) = paths.into_iter().next() else { return Ok(Value::Null) };
                app.session.execute("captions.import", json!({"path": path})).map_err(|e| e.to_string())
            }),
            _ => match EXPORT_SAVE_DIALOGS.iter().find(|(c, ..)| *c == id) {
                Some(&(_, filter, ext)) => self.export_save_dialog(id, filter, ext, params),
                None => Err(format!("no dialog for {id}")),
            },
        }
    }

    /// File ▸ Export ▸ EDL…, Final Cut Pro XML… etc. from the menus (#382): ask where to save, then
    /// run the command with that `path` and the rest of `params`.
    fn export_save_dialog(&mut self, id: &str, filter: &str, ext: &str, params: &Value) -> Result<Value, String> {
        lantern_film_engine::find_command(id).map_or(Ok(()), |c| (c.enabled)(&self.session))?;
        if !FileDialog::save_as(filter, &[ext], "").available(&self.hooks) {
            return Err("no save dialog available: run the command with a `path`".into());
        }
        // Timelines are named after the sequence; a selection must not suggest the open project's file.
        let sequence = self.session.state.active_sequence.and_then(|s| self.session.project.item(s)).map(|i| i.name.clone());
        let stem = match id {
            "file.exportAle" => self.session.project.name.clone(),
            "file.exportSelectionProject" => format!("{} selection", self.session.project.name),
            _ => sequence.unwrap_or_else(|| self.session.project.name.clone()),
        };
        let stem: String = stem.chars().map(|c| if matches!(c, '/' | '\\') || c.is_control() { '-' } else { c }).collect();
        let stem = if stem.trim().is_empty() { "Untitled".to_string() } else { stem };
        let mut p = params.as_object().cloned().unwrap_or_default();
        let id = id.to_string();
        self.pick(FileDialog::save_as(filter, &[ext], &format!("{stem}.{ext}")), move |app, paths| {
            let Some(path) = paths.into_iter().next() else { return Ok(Value::Null) };
            p.insert("path".into(), json!(path));
            let r = app.session.execute(&id, Value::Object(p)).map_err(|e| e.to_string());
            app.ui.status = match &r {
                Ok(_) => tlf!("Exported {path}", path),
                Err(e) => e.clone(),
            };
            r
        })
    }
}
