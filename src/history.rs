use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub enum SearchMode {
    Substring,
    Prefix,
    Fuzzy,
}

pub struct History {
    path: PathBuf,
    pub enabled: bool,
    pub limit: usize,
}

impl History {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            enabled: true,
            limit: 10_000,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn connect(&self) -> Result<Connection, Box<dyn std::error::Error>> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Connection::open(&self.path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS commands (
                id INTEGER PRIMARY KEY,
                command TEXT NOT NULL,
                timestamp TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                cwd TEXT NOT NULL,
                status INTEGER
            );",
        )?;
        Ok(db)
    }

    pub fn add(
        &self,
        command: &str,
        cwd: &str,
        status: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if !self.enabled || self.limit == 0 || command.trim().is_empty() {
            return Ok(());
        }
        let mut db = self.connect()?;
        self.add_with_connection(&mut db, command, cwd, status)
    }

    pub fn import(&self, text: &str, cwd: &str) -> Result<(), Box<dyn std::error::Error>> {
        if !self.enabled || self.limit == 0 {
            return Ok(());
        }
        let mut commands = text.lines().filter(|line| !line.trim().is_empty());
        let Some(first) = commands.next() else {
            return Ok(());
        };
        let mut db = self.connect()?;
        for command in std::iter::once(first).chain(commands) {
            self.add_with_connection(&mut db, command, cwd, 0)?;
        }
        Ok(())
    }

    fn add_with_connection(
        &self,
        db: &mut Connection,
        command: &str,
        cwd: &str,
        status: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let has_session_id: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('commands') WHERE name = 'session_id')",
            [],
            |row| row.get(0),
        )?;
        let tx = db.transaction()?;
        let last: Option<String> = tx
            .query_row(
                "SELECT command FROM commands ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if last.as_deref() == Some(command) {
            tx.execute(
                "DELETE FROM commands WHERE id = (SELECT MAX(id) FROM commands)",
                [],
            )?;
        }
        if has_session_id {
            tx.execute(
                "INSERT INTO commands(command, cwd, status, session_id) VALUES(?1, ?2, ?3, ?4)",
                params![command, cwd, status, std::process::id().to_string()],
            )?;
        } else {
            tx.execute(
                "INSERT INTO commands(command, cwd, status) VALUES(?1, ?2, ?3)",
                params![command, cwd, status],
            )?;
        }
        tx.execute(
            "DELETE FROM commands WHERE id NOT IN \
             (SELECT id FROM commands ORDER BY id DESC LIMIT ?1)",
            [i64::try_from(self.limit)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn search(
        &self,
        text: &str,
        mode: SearchMode,
        limit: usize,
    ) -> Result<Vec<(i64, String)>, Box<dyn std::error::Error>> {
        if limit == 0 || !self.path.try_exists()? {
            return Ok(Vec::new());
        }
        let db = self.connect()?;
        let escaped = text
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = match mode {
            SearchMode::Prefix => format!("{escaped}%"),
            SearchMode::Substring => format!("%{escaped}%"),
            SearchMode::Fuzzy => "%".to_string(),
        };
        let mut statement = db.prepare(
            "SELECT id, command FROM commands WHERE command LIKE ?1 ESCAPE '\\' ORDER BY id DESC",
        )?;
        let rows = statement.query_map([pattern], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut entries = Vec::new();
        let needle = text.to_lowercase().replace(' ', "");
        for row in rows {
            let (id, command): (i64, String) = row?;
            if matches!(mode, SearchMode::Fuzzy) {
                let mut chars = needle.chars().peekable();
                for c in command.to_lowercase().chars() {
                    if chars.peek() == Some(&c) {
                        chars.next();
                    }
                }
                if chars.peek().is_some() {
                    continue;
                }
            }
            entries.push((id, command));
            if entries.len() >= limit {
                break;
            }
        }
        Ok(entries)
    }

    pub fn get(&self, id: i64) -> Result<Option<String>, Box<dyn std::error::Error>> {
        if !self.path.try_exists()? {
            return Ok(None);
        }
        Ok(self
            .connect()?
            .query_row("SELECT command FROM commands WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn clear(&self) -> Result<(), Box<dyn std::error::Error>> {
        if self.path.try_exists()? {
            self.connect()?.execute("DELETE FROM commands", [])?;
        }
        Ok(())
    }
}
