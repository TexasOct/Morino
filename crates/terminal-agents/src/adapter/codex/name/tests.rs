use std::{ffi::CString, io::BufReader, process::Child};

use super::*;

fn named(title: &str, name: Option<&str>) -> Option<CurrentName> {
    Some(CurrentName {
        explicit: Some(name.map(str::to_owned)),
        automatic: clean(title),
        use_index_automatic: false,
    })
}

fn writer(path: &Path) -> Connection {
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY, title TEXT NOT NULL, name TEXT);
        INSERT INTO threads VALUES('s1', 'Native default title', NULL);
        INSERT INTO threads VALUES('foreign', 'Never show foreign title', 'Foreign');",
        )
        .unwrap();
    connection
}

#[test]
fn metadata_authority_requires_explicit_absolute_file_paths() {
    use std::ffi::OsStr;
    assert_eq!(source(None, None), None);
    assert_eq!(
        source(
            Some(OsStr::new("")),
            Some(OsStr::new("relative/state.sqlite"))
        ),
        None
    );
    let directory = tempfile::tempdir().unwrap();
    let index = directory.path().join("custom-index.jsonl");
    let database = directory.path().join("custom-state.sqlite");
    assert_eq!(
        source(Some(index.as_os_str()), None),
        Some(crate::names::Source {
            index: Some(index.clone()),
            metadata: None
        }),
    );
    assert_eq!(
        source(None, Some(database.as_os_str())),
        Some(crate::names::Source {
            index: None,
            metadata: Some(database.clone())
        }),
    );
    assert_eq!(
        source(Some(index.as_os_str()), Some(database.as_os_str())),
        Some(crate::names::Source {
            index: Some(index),
            metadata: Some(database)
        }),
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn native_default_explicit_name_and_clear_are_distinct_from_missing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state_5.sqlite");
    let connection = writer(&path);
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("Native default title", None)
    );
    connection
        .execute(
            "UPDATE threads SET name=' Explicit rename ' WHERE id='s1'",
            [],
        )
        .unwrap();
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("Native default title", Some("Explicit rename"))
    );
    connection
        .execute("UPDATE threads SET name=NULL WHERE id='s1'", [])
        .unwrap();
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("Native default title", None)
    );
    assert_eq!(read_database(&path, "missing").unwrap(), None);
    connection
        .execute("UPDATE threads SET title='' WHERE id='s1'", [])
        .unwrap();
    assert_eq!(read_database(&path, "s1").unwrap(), named("", None));
}

#[test]
fn live_wal_reads_commits_without_creating_or_mutating_native_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("db ?#%.sqlite");
    let connection = writer(&path);
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL; UPDATE threads SET title='Committed in WAL' WHERE id='s1';",
        )
        .unwrap();
    let snapshot = || {
        let mut files = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    std::fs::read(&path).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        files.sort();
        files
    };
    let before = snapshot();
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("Committed in WAL", None)
    );
    assert_eq!(snapshot(), before);
    connection
        .execute("UPDATE threads SET name='WAL rename' WHERE id='s1'", [])
        .unwrap();
    let before = snapshot();
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("Committed in WAL", Some("WAL rename"))
    );
    assert_eq!(snapshot(), before);
}

#[test]
fn independent_wal_writer_remains_writable_and_reader_leaves_no_files() {
    use std::{
        io::{BufRead as _, Write as _},
        process::{Command, Stdio},
    };
    struct Writer(Child);
    impl Drop for Writer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state_5.sqlite");
    let mut writer = Writer(
        Command::new("/usr/bin/python3")
            .arg("-u")
            .arg("-c")
            .arg(
                r#"
import sqlite3,sys
c=sqlite3.connect(sys.argv[1]);c.execute('pragma journal_mode=WAL')
c.execute('create table threads(id TEXT PRIMARY KEY,title TEXT,name TEXT)')
c.execute("insert into threads values('s1','External default',NULL)");c.commit()
print('ready',flush=True)
for line in sys.stdin:
 c.execute("update threads set name='External rename' where id='s1'");c.commit()
 print('committed',flush=True)
"#,
            )
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let output = writer.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(),
        "ready"
    );
    let snapshot = || {
        let mut files = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    std::fs::read(&path).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        files.sort();
        files
    };
    let before = snapshot();
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("External default", None)
    );
    assert_eq!(snapshot(), before);
    writeln!(writer.0.stdin.as_mut().unwrap(), "rename").unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap(),
        "committed"
    );
    let before = snapshot();
    assert_eq!(
        read_database(&path, "s1").unwrap(),
        named("External default", Some("External rename"))
    );
    assert_eq!(snapshot(), before);
    drop(writer);
    reader.join().unwrap();
}

#[test]
fn special_files_and_symlinks_are_not_native_databases() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let real = directory.path().join("real.sqlite");
    let _connection = writer(&real);
    let path = directory.path().join("state_5.sqlite");
    symlink(&real, &path).unwrap();
    assert_eq!(read_database(&path, "s1").unwrap(), None);
    std::fs::remove_file(&path).unwrap();
    let fifo = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a fresh fixture path is NUL-terminated, and no reader has opened it.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let started = Instant::now();
    assert_eq!(read_database(&path, "s1").unwrap(), None);
    assert!(started.elapsed() < Duration::from_millis(250));
}

#[test]
fn missing_locked_or_unknown_schema_is_unavailable_without_creation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state_5.sqlite");
    assert!(read_database(&path, "s1").is_err());
    assert!(!path.exists());
    let connection = writer(&path);
    connection.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let started = Instant::now();
    assert!(read_database(&path, "s1").is_err());
    assert!(started.elapsed() < Duration::from_millis(250));
    connection.execute_batch("ROLLBACK; DROP TABLE threads; CREATE VIEW threads AS SELECT 's1' AS id, 'Spoofed' AS title;").unwrap();
    assert_eq!(read_database(&path, "s1").unwrap(), None);
}
