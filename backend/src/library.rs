//! Saved Studio projects, and what has been marked so far.

use crate::{files, lock, studio};
use serde::de::IgnoredAny;
use serde::Deserialize;
use shared::{Document, ProjectSummary, RunRecord};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const HISTORY: &str = "history.jsonl";
const MOST_RUNS: usize = 200;

#[derive(Debug)]
pub enum Problem {
    /// There is no such project.
    Missing,
    /// The name or the content is no good.
    Unusable(String),
    Disk(std::io::Error),
}

impl From<std::io::Error> for Problem {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            ErrorKind::NotFound => Self::Missing,
            _ => Self::Disk(e),
        }
    }
}

/// The folder of saved documents.
#[derive(Clone)]
pub struct Projects {
    folder: PathBuf,
    /// One change at a time.
    changing: Arc<Mutex<()>>,
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

impl Projects {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            changing: Arc::default(),
        }
    }

    fn file(name: &str) -> Result<String, Problem> {
        if files::is_plain(name) {
            Ok(format!("{name}.json"))
        } else {
            Err(Problem::Unusable(files::PLAIN.into()))
        }
    }

    /// The one changed last comes first. Files that cannot be read are left out.
    pub fn list(&self) -> std::io::Result<Vec<ProjectSummary>> {
        #[derive(Deserialize)]
        struct Outline {
            objects: Vec<IgnoredAny>,
        }
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&self.folder)? {
            let entry = entry?;
            let file = entry.file_name();
            let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".json")) else {
                continue;
            };
            let outline = std::fs::read(entry.path())
                .and_then(|text| Ok(serde_json::from_slice::<Outline>(&text)?))
                .and_then(|o| Ok((o, entry.metadata()?.modified()?)));
            match outline {
                Ok((outline, modified)) => found.push((
                    modified,
                    ProjectSummary {
                        name: name.into(),
                        objects: outline.objects.len(),
                        modified_unix_s: seconds(modified),
                    },
                )),
                Err(e) => tracing::warn!("project {name} cannot be read: {e}"),
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        Ok(found.into_iter().map(|f| f.1).collect())
    }

    /// Replaces what was saved under this name before.
    pub fn save(&self, name: &str, doc: &Document) -> Result<ProjectSummary, Problem> {
        let file = Self::file(name)?;
        let text = serde_json::to_vec(doc).map_err(std::io::Error::from)?;
        let _alone = lock(&self.changing);
        files::replace(&self.folder, &file, &text)?;
        Ok(ProjectSummary {
            name: name.into(),
            objects: doc.objects.len(),
            modified_unix_s: seconds(self.folder.join(&file).metadata()?.modified()?),
        })
    }

    pub fn load(&self, name: &str) -> Result<Document, Problem> {
        let text = std::fs::read(self.folder.join(Self::file(name)?))?;
        let doc: Document = serde_json::from_slice(&text)
            .map_err(|e| Problem::Unusable(format!("{name} is damaged: {e}")))?;
        studio::sound(&doc).map_err(Problem::Unusable)?;
        Ok(doc)
    }

    pub fn remove(&self, name: &str) -> Result<(), Problem> {
        let file = Self::file(name)?;
        let _alone = lock(&self.changing);
        Ok(std::fs::remove_file(self.folder.join(file))?)
    }
}

/// One line for every run that sent light, the newest at the end.
#[derive(Clone)]
pub struct History(PathBuf);

impl History {
    pub fn within(data: &std::path::Path) -> Self {
        Self(data.join(HISTORY))
    }

    pub fn add(&self, run: &RunRecord) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(run)?;
        line.push(b'\n');
        let mut options = std::fs::OpenOptions::new();
        let mut file = options.create(true).read(true).append(true).open(&self.0)?;
        // A crash may have cut the last line short. It must not spoil this one.
        if file.metadata()?.len() > 0 {
            let mut last = [0];
            file.seek(SeekFrom::End(-1))?;
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                line.insert(0, b'\n');
            }
        }
        file.write_all(&line)?;
        file.sync_data()
    }

    /// The newest first. Lines that cannot be read are left out.
    pub fn newest(&self) -> std::io::Result<Vec<RunRecord>> {
        let text = match std::fs::read(&self.0) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            text => text?,
        };
        Ok(text
            .rsplit(|&b| b == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .take(MOST_RUNS)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn projects_come_back_and_names_stay_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("projects");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(dir.path().join("camera.json"), "{}").unwrap();
        let projects = Projects::new(folder.clone());
        for name in ["first", "2nd plate_v1.2", "third"] {
            let saved = projects.save(name, &Document::new(name)).unwrap();
            assert_eq!((saved.name.as_str(), saved.objects), (name, 0));
            std::thread::sleep(Duration::from_millis(20));
        }
        projects.save("first", &Document::new("newer")).unwrap();
        std::fs::write(folder.join("broken.json"), "{ half").unwrap();
        let names = |p: &Projects| -> Vec<String> {
            p.list().unwrap().into_iter().map(|s| s.name).collect()
        };
        assert_eq!(names(&projects), ["first", "third", "2nd plate_v1.2"]);
        assert_eq!(projects.load("first").unwrap().name, "newer");
        assert!(matches!(projects.load("broken"), Err(Problem::Unusable(_))));

        projects.remove("third").unwrap();
        assert!(matches!(projects.remove("third"), Err(Problem::Missing)));
        assert!(matches!(projects.load("third"), Err(Problem::Missing)));
        let long = "x".repeat(81);
        for bad in [
            "",
            ".",
            "..",
            ".x",
            "../camera",
            "a/b",
            "a\\b",
            "a\0",
            "é",
            &long,
        ] {
            let doc = Document::new("bad");
            assert!(matches!(
                projects.save(bad, &doc),
                Err(Problem::Unusable(_))
            ));
            assert!(matches!(projects.load(bad), Err(Problem::Unusable(_))));
            assert!(matches!(projects.remove(bad), Err(Problem::Unusable(_))));
        }
        assert!(dir.path().join("camera.json").exists());
    }

    #[test]
    fn history_survives_a_line_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::within(dir.path());
        assert!(history.newest().unwrap().is_empty());
        let run = |n: u64| RunRecord {
            timestamp_unix_s: n,
            doc_name: "two\nlines".into(),
            doc_version: n,
            passes: 1,
            strokes: 2,
            polylines: 3,
            elapsed_seconds: 1.5,
            outcome: "completed".into(),
            detail: None,
        };
        history.add(&run(1)).unwrap();
        let path = dir.path().join(HISTORY);
        let mut text = std::fs::read(&path).unwrap();
        text.extend(b"{\"timestamp_unix_s\":7,");
        std::fs::write(&path, text).unwrap();
        for n in 2..=250 {
            history.add(&run(n)).unwrap();
        }
        let newest = history.newest().unwrap();
        assert_eq!(newest.len(), MOST_RUNS);
        assert_eq!(
            (newest[0].clone(), newest[199].clone()),
            (run(250), run(51))
        );
    }
}
