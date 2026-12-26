//! The part of `.editorconfig` that `jsonvet fmt` reads: `indent_style`, `indent_size` (with
//! `tab_width` behind `indent_size = tab`), `max_line_length` and `root = true`. ec4rs parses the
//! files and matches the section globs, paths included; any other key is ignored.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ec4rs::property::{IndentSize, IndentStyle, MaxLineLen, TabWidth};
use ec4rs::{ConfigParser, Properties, PropertiesSource, Section};
use jsonvet::Indent;

use crate::read::{MAX_CONFIG_BYTES, read_small};

/// What `.editorconfig` files say about one file's layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub(crate) indent: Option<Indent>,
    pub(crate) width: Option<usize>,
}

/// One `.editorconfig`, parsed.
struct File {
    root: bool,
    sections: Vec<Section>,
}

/// The `.editorconfig` files read so far, by folder, so a run reads each folder's once. A
/// folder with none is kept too.
#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<PathBuf, Option<Arc<File>>>>);

impl Cache {
    fn file(&self, dir: &Path) -> Option<Arc<File>> {
        let found = |map: &HashMap<PathBuf, Option<Arc<File>>>| map.get(dir).cloned();
        let lock = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = found(&lock()) {
            return file;
        }
        // Read outside the lock; two threads reading the same folder at once is harmless.
        let file = read_small(&dir.join(".editorconfig"), MAX_CONFIG_BYTES)
            .ok()
            .map(|text| Arc::new(parse(&text)));
        lock().insert(dir.to_owned(), file.clone());
        file
    }

    /// The style for `file` from the `.editorconfig` files in `dirs`, nearest first: the
    /// folders from `file`'s own up, as absolute paths. The search stops after the first file
    /// with `root = true`; a nearer file wins over a farther one.
    pub(crate) fn style(&self, file: &Path, dirs: &[PathBuf]) -> Style {
        let (Some(own), Some(name)) = (dirs.first(), file.file_name()) else {
            return Style::default();
        };
        let full = own.join(name);
        let mut found = Vec::new();
        for dir in dirs {
            let Some(config) = self.file(dir) else {
                continue;
            };
            let root = config.root;
            found.push((dir, config));
            if root {
                break;
            }
        }
        let mut props = Properties::new();
        for (dir, config) in found.iter().rev() {
            // Section globs are relative to the folder of their `.editorconfig`.
            let path = full.strip_prefix(dir).unwrap_or(&full);
            for section in &config.sections {
                // Infallible for a section.
                let _ = section.apply_to(&mut props, path);
            }
        }
        resolve(props)
    }
}

/// The sections of an `.editorconfig`. A line ec4rs cannot read is dropped first, as editors
/// skip it, rather than ending the file there.
fn parse(text: &str) -> File {
    let text: String = text
        .lines()
        .filter(|line| ConfigParser::new(line.as_bytes()).is_ok())
        .flat_map(|line| [line, "\n"])
        .collect();
    let Ok(parser) = ConfigParser::new(text.as_bytes()) else {
        return File {
            root: false,
            sections: Vec::new(),
        };
    };
    File {
        root: parser.is_root,
        sections: parser.map_while(Result::ok).collect(),
    }
}

fn resolve(mut props: Properties) -> Style {
    for (_, value) in &mut props {
        value.filter_unset_mut();
    }
    let size_is_tab = matches!(props.get::<IndentSize>(), Ok(IndentSize::UseTabWidth));
    // Only `indent_size = tab` takes `tab_width`: a `tab_width` alone sets no indent, as in
    // editorconfig-core-c.
    let size = match props.get::<IndentSize>() {
        Ok(IndentSize::Value(n)) => Some(n),
        Ok(IndentSize::UseTabWidth) => match props.get::<TabWidth>() {
            Ok(TabWidth::Value(n)) => Some(n),
            _ => None,
        },
        _ => None,
    };
    let spaces = size.filter(|&n| n <= 16).map(Indent::Spaces);
    let indent = match props.get::<IndentStyle>() {
        Ok(IndentStyle::Tabs) => Some(Indent::Tab),
        Ok(IndentStyle::Spaces) => spaces,
        Err(raw) if raw.is_unset() && size_is_tab => Some(Indent::Tab),
        Err(raw) if raw.is_unset() => spaces,
        Err(_) => None,
    };
    let width = match props.get::<MaxLineLen>() {
        Ok(MaxLineLen::Value(n)) if n >= 1 => Some(n),
        _ => None,
    };
    Style { indent, width }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use jsonvet::Indent;

    use super::{Cache, Style};

    /// The style for `file` (relative to a fresh folder) from `configs`, each an
    /// `.editorconfig`'s folder (relative too) and text.
    fn style_in(file: &str, configs: &[(&str, &str)]) -> Style {
        let tmp = std::env::temp_dir().join(format!(
            "jsonvet-editorconfig-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        for (dir, text) in configs {
            let dir = tmp.join(dir);
            fs::create_dir_all(&dir).expect("make folder");
            fs::write(dir.join(".editorconfig"), text).expect("write .editorconfig");
        }
        let full = tmp.join(file);
        let dirs: Vec<PathBuf> = full
            .parent()
            .expect("a folder")
            .ancestors()
            .take_while(|dir| dir.starts_with(&tmp))
            .map(Path::to_path_buf)
            .collect();
        let style = Cache::default().style(&full, &dirs);
        fs::remove_dir_all(&tmp).expect("clean up");
        style
    }

    fn style(name: &str, text: &str) -> Style {
        style_in(name, &[("", text)])
    }

    #[test]
    fn simple_globs_pick_their_files() {
        let text = "root = true\n[*]\nindent_size = 4\n[*.{json,jsonc}]\nmax_line_length = 100\n\
                    [*.md]\nindent_size = 8\n[src/*.json]\nindent_size = 9\n";
        let both = Style {
            indent: Some(Indent::Spaces(4)),
            width: Some(100),
        };
        assert_eq!(style("a.json", text), both);
        assert_eq!(style("a.jsonc", text), both);
        let one = Style {
            indent: Some(Indent::Spaces(4)),
            width: None,
        };
        assert_eq!(style("a.json5", text), one);
    }

    #[test]
    fn a_glob_with_a_path_applies_below_its_folder_only() {
        let text = "[*]\nindent_size = 2\n[src/**.json]\nindent_size = 4\n\
                    [docs/*.json]\nmax_line_length = 60\n";
        assert_eq!(style("src/a.json", text).indent, Some(Indent::Spaces(4)));
        assert_eq!(
            style("src/deep/a.json", text).indent,
            Some(Indent::Spaces(4))
        );
        assert_eq!(style("lib/a.json", text).indent, Some(Indent::Spaces(2)));
        assert_eq!(
            style("lib/src/a.json", text).indent,
            Some(Indent::Spaces(2))
        );
        assert_eq!(style("docs/a.json", text).width, Some(60));
        assert_eq!(style("docs/deep/a.json", text).width, None);
        // Relative to the folder of the `.editorconfig` that holds the section.
        let nested = [
            ("", "root = true\n"),
            ("pkg", "[src/*.json]\nindent_size = 3\n"),
        ];
        assert_eq!(
            style_in("pkg/src/a.json", &nested).indent,
            Some(Indent::Spaces(3))
        );
        assert_eq!(style_in("src/a.json", &nested).indent, None);
    }

    #[test]
    fn root_stops_the_search_and_a_nearer_file_wins_key_by_key() {
        let outer = "[*]\nindent_size = 8\nmax_line_length = 40\n";
        let both = [("", outer), ("sub", "[*]\nindent_size = 4\n")];
        assert_eq!(
            style_in("sub/a.json", &both),
            Style {
                indent: Some(Indent::Spaces(4)),
                width: Some(40),
            }
        );
        let root = [("", outer), ("sub", "root = true\n[*]\nindent_size = 4\n")];
        assert_eq!(
            style_in("sub/a.json", &root),
            Style {
                indent: Some(Indent::Spaces(4)),
                width: None,
            }
        );
        let unset = [("", outer), ("sub", "[*]\nmax_line_length = unset\n")];
        assert_eq!(style_in("sub/a.json", &unset).width, None);
    }

    #[test]
    fn tabs_unset_and_off_are_read() {
        assert_eq!(
            style("a.json", "[*]\nindent_style = tab\n").indent,
            Some(Indent::Tab)
        );
        assert_eq!(
            style("a.json", "[*]\nindent_size = tab\n").indent,
            Some(Indent::Tab)
        );
        assert_eq!(
            style(
                "a.json",
                "[*]\nindent_style = space\nindent_size = tab\ntab_width = 3\n"
            )
            .indent,
            Some(Indent::Spaces(3))
        );
        assert_eq!(
            style("a.json", "[*]\nindent_size = 4\nindent_size = unset\n").indent,
            None
        );
        assert_eq!(style("a.json", "[*]\nmax_line_length = off\n").width, None);
        assert_eq!(style("a.json", "[*]\nmax_line_length = 0\n").width, None);
        assert_eq!(style("a.json", "[*]\ntab_width = 8\n").indent, None);
        assert_eq!(
            style(
                "a.json",
                "[*]\nindent_size = 2\nindent_size = unset\ntab_width = 4\n"
            )
            .indent,
            None
        );
        assert_eq!(style("a.json", "[*]\nindent_size = 17\n").indent, None);
        assert_eq!(
            style("a.json", "[*]\nindent_style = bogus\nindent_size = 4\n").indent,
            None
        );
        assert_eq!(
            style(
                "a.json",
                "[*]\nINDENT_STYLE = Space\nIndent_Size = 3 # not a comment\n"
            )
            .indent,
            None
        );
        assert_eq!(
            style(
                "a.json",
                "# c\n[*]\n; c\nindent_style = space\nnot a pair\nindent_size = 3\n"
            )
            .indent,
            Some(Indent::Spaces(3))
        );
    }
}
