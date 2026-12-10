//! A database of its own for one test, on the Postgres that `DATABASE_URL` names, dropped with its guard.

use std::sync::atomic::{AtomicU32, Ordering};

use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A database created for one test, and the pool over it. Dropping it drops the database.
pub struct Scratch {
    pub db: DatabaseConnection,
    admin: String,
    name: String,
}

const PLACEMENT_REQUIRED: &str = "SELECT EXISTS (SELECT 1 FROM information_schema.columns \
    WHERE table_name='items' AND column_name='area_id' AND is_nullable='NO')";

/// Lets a seed write a search row from the id, title, body and files it names, as the table once held
/// them: each insert into `search_text` becomes a row of `search` with the vector built from them.
const SEARCH_TEXT_PROBE: &str = "SELECT NOT EXISTS (SELECT 1 FROM information_schema.columns \
    WHERE table_name='search' AND column_name='title')";

/// Lets a seed write an item's body on its `items` row, as the table once held it: the column is there
/// while the seed runs, and each body it was given then moves to `item_bodies`, every item having a row.
const BODIES_APART: &str = "SELECT to_regclass('item_bodies') IS NOT NULL AND NOT EXISTS (SELECT 1 \
    FROM information_schema.columns WHERE table_name='items' AND column_name='body')";

/// Puts an item written with no area in its project's first area, for the seeds that do not care.
const PLACE: &str = r"
CREATE FUNCTION seed_place() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.area_id IS NULL THEN
    SELECT MIN(id) INTO NEW.area_id FROM areas WHERE project = NEW.project;
    IF NEW.area_id IS NULL THEN
      INSERT INTO areas (id, project, name, position)
        VALUES (1000000000 + (SELECT COUNT(*) FROM areas), NEW.project, 'seeded', 1000000)
        RETURNING id INTO NEW.area_id;
    END IF;
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER seed_place BEFORE INSERT ON items FOR EACH ROW EXECUTE FUNCTION seed_place();
";

impl Scratch {
    /// A new database with the schema applied, reached through a pool of `connections`.
    ///
    /// # Panics
    /// `DATABASE_URL` is unset, or the server refuses to create the database.
    pub async fn new(connections: u32) -> Self {
        let s = Self::bare(connections).await;
        crate::migrate(&s.db)
            .await
            .expect("migrate the scratch database");
        s
    }

    /// A new database with nothing in it, not even the migrations table.
    ///
    /// # Panics
    /// `DATABASE_URL` is unset, or the server refuses to create the database.
    pub async fn bare(connections: u32) -> Self {
        let admin = std::env::var("DATABASE_URL").expect(
            "the tests need DATABASE_URL: a Postgres on which this user can create databases",
        );
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("docket_test_{}_{n}", std::process::id());
        let root = Database::connect(&admin).await.expect("reach DATABASE_URL");
        if n == 0 {
            drop_dead(&root).await;
        }
        root.execute_unprepared(&format!("CREATE DATABASE {name}"))
            .await
            .expect("create the scratch database");
        root.close().await.ok();
        let mut options = ConnectOptions::new(with_database(&admin, &name));
        options.max_connections(connections).sqlx_logging(false);
        let db = Database::connect(options)
            .await
            .expect("reach the scratch database");
        Self { db, admin, name }
    }

    /// Rows written by hand with their own keys, each identity then moved past them. Once an item's
    /// area is required, an item the SQL gives none is put in its project's first area, made for it
    /// when the project has none.
    ///
    /// # Panics
    /// The database refuses the SQL.
    pub async fn seed(&self, sql: &str) {
        let required: bool = self
            .db
            .query_one_raw(crate::statement(PLACEMENT_REQUIRED, vec![]))
            .await
            .expect("read whether an item's area is required")
            .and_then(|r| r.try_get_by_index(0).ok())
            .unwrap_or(false);
        let searchable: bool = self
            .db
            .query_one_raw(crate::statement(SEARCH_TEXT_PROBE, vec![]))
            .await
            .expect("read whether the search table holds the text")
            .and_then(|r| r.try_get_by_index(0).ok())
            .unwrap_or(false);
        let apart: bool = self
            .db
            .query_one_raw(crate::statement(BODIES_APART, vec![]))
            .await
            .expect("read whether the bodies are kept apart from the items")
            .and_then(|r| r.try_get_by_index(0).ok())
            .unwrap_or(false);
        let sql = if apart {
            format!(
                "ALTER TABLE items ADD COLUMN body TEXT COLLATE \"C\";\n{sql}\n;\n\
                 INSERT INTO item_bodies (rid, body) SELECT rid, body FROM items WHERE body IS NOT NULL \
                 ON CONFLICT (rid) DO UPDATE SET body = EXCLUDED.body;\n\
                 INSERT INTO item_bodies (rid) SELECT rid FROM items ON CONFLICT (rid) DO NOTHING;\n\
                 ALTER TABLE items DROP COLUMN body;"
            )
        } else {
            sql.to_string()
        };
        let sql = if searchable {
            let vector = crate::search_vector("NEW.title", "NEW.id", "NEW.files", "NEW.body");
            format!(
                "CREATE TABLE search_text (rid BIGINT, id TEXT, title TEXT, body TEXT, files TEXT);\n\
                 CREATE FUNCTION seed_search() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN \
                 INSERT INTO search (rid, files, doc) VALUES (NEW.rid, NEW.files, {vector}); RETURN NULL; END $f$;\n\
                 CREATE TRIGGER seed_search BEFORE INSERT ON search_text FOR EACH ROW EXECUTE FUNCTION seed_search();\n\
                 {sql}\n;\nDROP TABLE search_text; DROP FUNCTION seed_search();"
            )
        } else {
            sql
        };
        let sql = if required {
            format!(
                "{PLACE}\n{sql}\n;\nDROP TRIGGER seed_place ON items; DROP FUNCTION seed_place();"
            )
        } else {
            sql
        };
        self.db
            .execute_unprepared(&sql)
            .await
            .expect("seed the scratch database");
        crate::reset_identities(&self.db)
            .await
            .expect("move the identities past the seeded rows");
    }

    /// The URL of this database.
    #[must_use]
    pub fn url(&self) -> String {
        with_database(&self.admin, &self.name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let admin = self.admin.clone();
        let drop = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        let gone = std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async {
                if let Ok(root) = Database::connect(&admin).await {
                    root.execute_unprepared(&drop).await.ok();
                    root.close().await.ok();
                }
            });
        });
        gone.join().ok();
    }
}

/// The process id in the name of a scratch database, `None` for any other database.
fn owner_pid(name: &str) -> Option<u32> {
    name.strip_prefix("docket_test_")?
        .split('_')
        .next()?
        .parse()
        .ok()
}

/// Whether a process with this id runs on this host. Where `/proc` is absent every process counts as
/// alive, so nothing is dropped.
fn is_alive(pid: u32) -> bool {
    !std::path::Path::new("/proc/self").exists()
        || std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Drops the scratch databases whose test process is gone, left by runs that were killed before their
/// guards dropped. A database of a live process is left alone.
async fn drop_dead(root: &DatabaseConnection) {
    let Ok(rows) = root
        .query_all_raw(crate::statement(
            "SELECT datname FROM pg_database WHERE datname LIKE 'docket\\_test\\_%'",
            vec![],
        ))
        .await
    else {
        return;
    };
    for row in rows {
        let Ok(name) = row.try_get_by_index::<String>(0) else {
            continue;
        };
        if owner_pid(&name).is_some_and(|pid| !is_alive(pid)) {
            root.execute_unprepared(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                .await
                .ok();
        }
    }
}

/// The URL with its database name replaced, its query kept.
#[must_use]
pub fn with_database(url: &str, name: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((b, q)) => (b, format!("?{q}")),
        None => (url, String::new()),
    };
    let start = base.find("://").map_or(0, |i| i + 3);
    let server = match base[start..].find('/') {
        Some(i) => &base[..start + i],
        None => base,
    };
    format!("{server}/{name}{query}")
}

#[cfg(test)]
#[path = "tests/scratch.rs"]
mod tests;
