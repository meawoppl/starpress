//! The folder of SVG designs.

use crate::files;
use art::Design;
use std::path::PathBuf;

#[derive(Clone)]
pub struct Designs(pub PathBuf);

impl Designs {
    fn path(&self, name: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(files::is_plain(name), files::PLAIN);
        Ok(self.0.join(format!("{name}.svg")))
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".svg")?.to_owned()))
            .collect();
        names.sort();
        names
    }

    pub fn load(&self, name: &str) -> anyhow::Result<Design> {
        Ok(Design::parse(
            name,
            &std::fs::read_to_string(self.path(name)?)?,
        )?)
    }

    pub fn add(&self, name: &str, svg: &str) -> anyhow::Result<()> {
        let path = self.path(name)?;
        Design::parse(name, svg)?;
        anyhow::ensure!(!path.exists(), "there is already a design called {name}");
        std::fs::write(path, svg)?;
        Ok(())
    }
}
