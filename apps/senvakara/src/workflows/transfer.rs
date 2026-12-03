//! Export and import of a workflow as a file (ADR-040, WF-PROD-17). The backend turns a workflow
//! into text and text into a new workflow (no host, no secret, scripts unreviewed); this file owns
//! the dialogs and the disk: the save and open dialogs run on their own thread (`pick_path`), and
//! the file is read and written off the UI thread. A file over 4 MiB is refused before it is read.
//! An imported script is never run or shown on its own: the user opens it in its node.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use senvakara_app::workflow::MAX_IMPORT_BYTES;
use senvakara_app::{CoreError, ErrorCode, ExportedWorkflow, ImportedWorkflow};

use crate::inventory::friendly;
use crate::App;

const LIMIT: u64 = MAX_IMPORT_BYTES as u64;

/// Why a file of `bytes` bytes is refused as an import, or None when its size is fine.
pub(super) fn import_size_problem(bytes: u64) -> Option<String> {
    (bytes > LIMIT).then(|| {
        format!(
            "That file is too large to be a workflow (the limit is {} MiB).",
            LIMIT / (1024 * 1024)
        )
    })
}

fn read_problem(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "The file was not found.".into(),
        io::ErrorKind::PermissionDenied => "Senvakara may not read that file.".into(),
        io::ErrorKind::InvalidData => "That file is not text, so it cannot be a workflow.".into(),
        _ => format!("The file could not be read. ({error})"),
    }
}

/// The text of the file at `path`. Blocking: run it off the UI thread. A folder, a file over
/// the limit and a file that is not UTF-8 text give a sentence; a file over the limit is
/// refused from its size, before any of it is read.
pub(super) fn read_import_file(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| read_problem(&e))?;
    if !meta.is_file() {
        return Err("Choose a file, not a folder.".into());
    }
    if let Some(problem) = import_size_problem(meta.len()) {
        return Err(problem);
    }
    let mut text = String::new();
    // One byte more than the limit, in case the file grew since its size was read.
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|e| read_problem(&e))?;
    if let Some(problem) = import_size_problem(text.len() as u64) {
        return Err(problem);
    }
    // Notepad may put a byte order mark in front; JSON does not allow one.
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

/// The sentence for an import the backend refused: its reason in parentheses.
pub(super) fn import_problem(error: &CoreError) -> String {
    if error.code != ErrorCode::InvalidInput {
        return friendly(error);
    }
    if error.message.is_empty() {
        "That file could not be imported.".into()
    } else {
        format!("That file could not be imported. ({})", error.message)
    }
}

/// The line after a successful export.
pub(super) fn exported_note(file_name: &str) -> String {
    format!("Exported to {file_name}. Hosts and secrets are not in the file.")
}

fn file_name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

impl App {
    /// Export...: writes pending edits, asks the backend for the file text, then asks where to
    /// save it.
    pub(super) fn workflows_export(self: &Rc<Self>) {
        let Some((id, name, graph)) = self.workflows_snapshot() else {
            return;
        };
        self.workflows_note("");
        self.wf.busy.set(true);
        let backend = self.backend.clone();
        // The backend exports what is stored, so the canvas is stored first, in the same task:
        // nothing can run between the two.
        self.run(
            async move {
                backend
                    .workflow_save(Some(id.clone()), name, &graph)
                    .and_then(|_| backend.workflow_export(&id))
            },
            |app, result| {
                app.wf.busy.set(false);
                match result {
                    Ok(exported) => app.workflows_export_pick(exported),
                    Err(error) => app.workflows_error(&friendly(&error)),
                }
            },
        );
    }

    fn workflows_export_pick(self: &Rc<Self>, exported: ExportedWorkflow) {
        let dialog = rfd::FileDialog::new()
            .set_title("Export workflow")
            .set_file_name(exported.suggested_file_name)
            .add_filter("Senvakara workflow", &["json"]);
        let text = exported.text;
        self.pick_path(dialog, true, move |app, path| {
            app.workflows_export_write(path, text)
        });
    }

    fn workflows_export_write(self: &Rc<Self>, path: PathBuf, text: String) {
        self.wf.busy.set(true);
        self.run(
            async move {
                let task =
                    tokio::task::spawn_blocking(move || std::fs::write(&path, text).map(|()| path));
                match task.await {
                    Ok(done) => done.map_err(|e| {
                        format!(
                            "The file could not be written. Check that you may save there. ({e})"
                        )
                    }),
                    Err(_) => Err("The file could not be written.".to_string()),
                }
            },
            |app, result| {
                app.wf.busy.set(false);
                match result {
                    Ok(path) => app.workflows_note(&exported_note(&file_name_of(&path))),
                    Err(sentence) => app.workflows_error(&sentence),
                }
            },
        );
    }

    /// Import...: asks for a `.json` file.
    pub(super) fn workflows_import_pick(self: &Rc<Self>) {
        let dialog = rfd::FileDialog::new()
            .set_title("Import workflow")
            .add_filter("Senvakara workflow", &["json"]);
        self.pick_path(dialog, false, |app, path| app.workflows_import_file(path));
    }

    /// Reads `path` and saves what is in it as a new workflow, then opens that workflow with
    /// its notes in the workflow panel.
    fn workflows_import_file(self: &Rc<Self>, path: PathBuf) {
        self.workflows_error("");
        self.workflows_note("");
        self.wf.busy.set(true);
        let backend = self.backend.clone();
        self.run(
            async move {
                let read = tokio::task::spawn_blocking(move || read_import_file(&path)).await;
                let text = read.unwrap_or_else(|_| Err("The file could not be read.".into()))?;
                backend
                    .workflow_import(text)
                    .map_err(|error| import_problem(&error))
            },
            |app, result: Result<ImportedWorkflow, String>| {
                app.wf.busy.set(false);
                match result {
                    Ok(imported) => app.workflows_imported(imported),
                    Err(sentence) => app.workflows_error(&sentence),
                }
            },
        );
    }

    fn workflows_imported(self: &Rc<Self>, imported: ImportedWorkflow) {
        let ImportedWorkflow { record, notes } = imported;
        self.workflows_reload(Some(record.id));
        // The notes are in the workflow panel: make sure it is on screen.
        self.with_view(|v| v.set_inspector_shown(true));
        self.workflows_import_notes(notes);
        self.workflows_note(&format!(
            "Imported \"{}\" as a new workflow. Its notes are in the workflow panel.",
            record.name
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file in the temp folder that is removed when the test ends.
    struct Temp(PathBuf);

    impl Temp {
        fn with(name: &str, bytes: &[u8]) -> Self {
            let path = std::env::temp_dir()
                .join(format!("senvakara-transfer-{}-{name}", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn four_mebibytes_is_the_most_a_file_may_have() {
        assert_eq!(import_size_problem(0), None);
        assert_eq!(import_size_problem(LIMIT), None);
        let problem = import_size_problem(LIMIT + 1).unwrap();
        assert!(problem.contains("4 MiB"), "{problem}");
    }

    #[test]
    fn a_file_over_the_limit_is_refused_and_a_small_one_is_read() {
        let big = Temp::with("big.json", &vec![b' '; LIMIT as usize + 1]);
        assert!(read_import_file(&big.0).unwrap_err().contains("4 MiB"));
        let small = Temp::with("small.json", br#"{"format":"x"}"#);
        assert_eq!(read_import_file(&small.0).unwrap(), r#"{"format":"x"}"#);
    }

    #[test]
    fn a_byte_order_mark_is_dropped_and_binary_data_is_refused() {
        let bom = Temp::with("bom.json", b"\xEF\xBB\xBF{}");
        assert_eq!(read_import_file(&bom.0).unwrap(), "{}");
        let binary = Temp::with("binary.json", &[0xff, 0xfe, 0x00, 0xd8]);
        assert!(read_import_file(&binary.0)
            .unwrap_err()
            .contains("not text"));
    }

    #[test]
    fn a_missing_file_and_a_folder_give_sentences() {
        let missing = std::env::temp_dir().join("senvakara-transfer-does-not-exist.json");
        assert_eq!(
            read_import_file(&missing).unwrap_err(),
            "The file was not found."
        );
        assert_eq!(
            read_import_file(&std::env::temp_dir()).unwrap_err(),
            "Choose a file, not a folder."
        );
    }

    #[test]
    fn a_refused_import_names_its_reason_and_other_errors_use_the_common_words() {
        let refused = CoreError::new(
            ErrorCode::InvalidInput,
            "the file is not a Senvakara workflow",
        );
        assert_eq!(
            import_problem(&refused),
            "That file could not be imported. (the file is not a Senvakara workflow)"
        );
        let empty = CoreError::new(ErrorCode::InvalidInput, "");
        assert_eq!(import_problem(&empty), "That file could not be imported.");
        let other = CoreError::new(ErrorCode::Timeout, "");
        assert_eq!(import_problem(&other), friendly(&other));
    }

    #[test]
    fn the_export_note_names_the_file_and_what_it_leaves_out() {
        assert_eq!(
            exported_note("web.senvakara-workflow.json"),
            "Exported to web.senvakara-workflow.json. Hosts and secrets are not in the file."
        );
        assert_eq!(
            file_name_of(Path::new("C:/Users/me/Desktop/web.json")),
            "web.json"
        );
    }
}
