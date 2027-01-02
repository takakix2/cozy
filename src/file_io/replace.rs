//! 在るファイルを、**そのファイルの性質を残したまま**置き換える（Windows の保存）。
//!
//! 素朴な rename（`MoveFileExW`）は新しいファイルを持ち込むので、そのファイルだけに付けた
//! アクセス権・隠しやシステムの属性・代替データストリーム・作った日時が**黙って消える**
//! （本物の Windows で確かめた）。`ReplaceFileW` はそれを全部引き継ぐ。
//!
//! ## 約束: どの失敗のしかたでも、元の中身がどこかに残る
//!
//! `ReplaceFileW` は 1 回の呼び出しの中で「元を控えの名前へ → 新しいほうを元の名前へ」と動かす
//! ので、途中で失敗しうる。文書に在る失敗のあと、どこに何が残るか（控えの名前を渡した場合）:
//!
//! | エラー | 元の名前 | 控えの名前 |
//! |---|---|---|
//! | 1175 `UNABLE_TO_REMOVE_REPLACED` | 元のファイル | 無い |
//! | 1176 `UNABLE_TO_MOVE_REPLACEMENT` | 元のファイル | 無い |
//! | 1177 `UNABLE_TO_MOVE_REPLACEMENT_2` | **無い** | 元のファイル |
//! | そのほか | 元のファイル | 無い |
//!
//! 🚨 控えの名前を渡さないと、1176 で**元のファイルが消える**。だから必ず渡す。
//!
//! ⭐ 片付けは**エラーの番号ではなく、在るファイルを見て**決める。控えが在れば元の名前へ戻し、
//! それから「その場に書く」へ落ちる。戻せなければ保存は失敗で、中身の在りかを言う。
//!
//! 📌 OS に頼む 1 行（[`replace_file`]）のほかは OS に依らないので、どの OS のテストでも
//! 失敗を差し込んで確かめられる。

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// 一時フォルダの中の名前。失敗を知らせる文にも出るので、読んで分かる語にする。
const NEW: &str = "new";
const OLD: &str = "old";

/// `real`（在るファイル）の中身を `bytes` にする。
///
/// `swap(new, real, old)` は「`real` を `old` へどけて、`new` を `real` にする」。本物は [`replace_file`]。
pub(super) fn save(
    real: &Path,
    bytes: &[u8],
    swap: impl FnOnce(&Path, &Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    // 同じフォルダの中に作る —— `ReplaceFileW` は 3 つとも同じボリュームに在ることを求める。
    let parent = match real.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let made = tempfile::Builder::new()
        .prefix(".cozy-save-")
        .tempdir_in(parent)
        .and_then(|dir| write_through(&dir.path().join(NEW), bytes).map(|()| dir));
    let dir = match made {
        Ok(dir) => dir,
        // フォルダには書けないが、ファイルには書けることがある（まだ `real` には触れていない）。
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return overwrite(real, bytes).map_err(Overwrite::into_error);
        }
        Err(e) => return Err(e),
    };
    let (new, old) = (dir.path().join(NEW), dir.path().join(OLD));

    let Err(refused) = swap(&new, real, &old) else {
        // 名前の入れ替えもディスクへ。控えを消すのはその後（できなくても、保存は済んでいる）。
        let _ = File::options()
            .write(true)
            .open(real)
            .and_then(|f| f.sync_all());
        // `dir` がここで消える。控えを消せなくても（ほかのプログラムが掴んでいる）保存は成功のまま。
        return Ok(());
    };

    // 控えが在る（か、在るかどうか分からない）なら、元の名前へ戻す。
    // ⚠️ `std::fs::rename` は使わない —— その間にほかの誰かが `real` を作っていたら、潰してしまう。
    if old.try_exists().unwrap_or(true)
        && let Err(stuck) = atomicwrites::move_atomic(&old, real)
        && stuck.kind() != io::ErrorKind::NotFound
    // 控えは無かった ＝ 何も動いていない
    {
        let dir = shown(dir.keep());
        return Err(io::Error::new(
            stuck.kind(),
            format!(
                "not saved, and the file could not be put back: its text is in {dir} as \
                 \"{OLD}\", yours as \"{NEW}\" ({refused}; {stuck})"
            ),
        ));
    }

    match overwrite(real, bytes) {
        Ok(()) => Ok(()),
        Err(Overwrite::Untouched(e)) => Err(e),
        // 途中まで書いて止まった。新しい中身は一時フォルダに丸ごと在るので、消さずに教える。
        Err(Overwrite::Torn(e)) => {
            let new = shown(dir.keep().join(NEW));
            Err(io::Error::new(
                e.kind(),
                format!("only partly saved: your whole text is in {new} ({e})"),
            ))
        }
    }
}

/// その場書きの失敗。**開けなかった**（中身は元のまま）のと、**書きかけ**を分ける。
enum Overwrite {
    Untouched(io::Error),
    Torn(io::Error),
}

impl Overwrite {
    fn into_error(self) -> io::Error {
        match self {
            Self::Untouched(e) | Self::Torn(e) => e,
        }
    }
}

fn overwrite(real: &Path, bytes: &[u8]) -> Result<(), Overwrite> {
    let mut file = File::create(real).map_err(Overwrite::Untouched)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(Overwrite::Torn)
}

/// 新しいファイルに書いて、ディスクに載せる。
fn write_through(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// 人に見せるパス。`canonicalize` が付ける `\\?\` を外す。
fn shown(path: PathBuf) -> String {
    let s = path.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_string(),
        },
        None => s,
    }
}

/// `ReplaceFileW`。`real` を `old` へどけて `new` を `real` にし、`real` の性質を引き継ぐ。
///
/// 🚨 旗は 0。`REPLACEFILE_IGNORE_ACL_ERRORS` / `_MERGE_ERRORS` は付けない —— 権利を写せなかった
/// ことが黙って成功になる。写せないなら失敗させて、その場に書く。
#[cfg(windows)]
pub(super) fn replace_file(new: &Path, real: &Path, old: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(Some(0)).collect() };
    let (new, real, old) = (wide(new), wide(real), wide(old));
    // SAFETY: 3 つとも NUL で終わる UTF-16 で、呼び出しの間は生きている。残りの 2 つは予約で、
    // null を渡すと決まっている。
    let done = unsafe {
        windows_sys::Win32::Storage::FileSystem::ReplaceFileW(
            real.as_ptr(),
            new.as_ptr(),
            old.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 失敗を差し込むテスト。**どの OS でも同じ物が走る。**
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn file_with(text: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix("cozy_replace_test_")
            .tempdir()
            .unwrap();
        let real = tmp.path().join("note.txt");
        fs::write(&real, text).unwrap();
        (tmp, real)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn refused() -> io::Error {
        io::Error::other("refused")
    }

    /// 失敗のあと、中身が残っている一時フォルダ。
    fn kept(dir: &Path) -> PathBuf {
        let name = names(dir)
            .into_iter()
            .find(|n| n.starts_with(".cozy-save-"))
            .expect("中身を残したフォルダが無い");
        dir.join(name)
    }

    #[test]
    fn a_replaced_file_leaves_nothing_beside_it() {
        let (tmp, real) = file_with("old text");
        save(&real, b"new", |new, real, old| {
            assert_eq!(
                fs::read(new).unwrap(),
                b"new",
                "書き終える前に置き換えている"
            );
            fs::rename(real, old)?;
            fs::rename(new, real)
        })
        .unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(names(tmp.path()), ["note.txt"]);
    }

    /// 1175・1176・そのほか: 何も動いていない。その場に書く。
    #[test]
    fn when_nothing_was_moved_the_file_is_written_in_place() {
        let (tmp, real) = file_with("a longer old text");
        let before = crate::file_io::hard_links::identity(&real);
        save(&real, b"new", |_, _, _| Err(refused())).unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(crate::file_io::hard_links::identity(&real), before);
        assert_eq!(names(tmp.path()), ["note.txt"]);
    }

    /// 1177: 元のファイルは控えの名前に在り、元の名前には何も無い。**戻してから**その場に書く
    /// —— 戻さずに書くと新しいファイルが出来て、性質が全部消える。
    #[test]
    fn a_file_that_was_moved_aside_is_put_back_first() {
        let (tmp, real) = file_with("a longer old text");
        let before = crate::file_io::hard_links::identity(&real);
        save(&real, b"new", |_, real, old| {
            fs::rename(real, old)?;
            Err(refused())
        })
        .unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(
            crate::file_io::hard_links::identity(&real),
            before,
            "元のファイルを戻さずに、新しいファイルを作っている"
        );
        assert_eq!(names(tmp.path()), ["note.txt"]);
    }

    /// 戻せない（その間にほかの誰かが同じ名前で作った）。どちらの中身も残し、在りかを言う。
    #[test]
    fn a_file_that_cannot_be_put_back_is_kept_and_named() {
        let (tmp, real) = file_with("old text");
        let err = save(&real, b"new", |_, real, old| {
            fs::rename(real, old)?;
            fs::write(real, "somebody else's")?;
            Err(refused())
        })
        .unwrap_err();

        assert_eq!(
            fs::read(&real).unwrap(),
            b"somebody else's",
            "他人の物を潰した"
        );
        let dir = kept(tmp.path());
        assert_eq!(fs::read(dir.join(OLD)).unwrap(), b"old text");
        assert_eq!(fs::read(dir.join(NEW)).unwrap(), b"new");
        let said = err.to_string();
        assert!(said.contains(&shown(dir)), "在りかを言っていない: {said}");
    }

    /// その間に元のファイルが消された。戻す物は無いので、新しい中身を書く。
    #[test]
    fn a_file_that_was_deleted_meanwhile_is_written_again() {
        let (tmp, real) = file_with("old text");
        save(&real, b"new", |_, real, _| {
            fs::remove_file(real)?;
            Err(refused())
        })
        .unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(names(tmp.path()), ["note.txt"]);
    }

    /// 書きかけで止まった（ディスクが一杯）。新しい中身の丸ごとの写しを残す。
    #[cfg(target_os = "linux")]
    #[test]
    fn a_torn_write_keeps_the_whole_new_text() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("full");
        std::os::unix::fs::symlink("/dev/full", &real).unwrap();
        let err = save(&real, b"new", |_, _, _| Err(refused())).unwrap_err();
        let new = kept(tmp.path()).join(NEW);
        assert_eq!(fs::read(&new).unwrap(), b"new");
        let said = err.to_string();
        assert!(said.contains(&shown(new)), "在りかを言っていない: {said}");
    }

    #[test]
    fn a_path_is_shown_without_the_verbatim_prefix() {
        assert_eq!(shown(r"\\?\C:\a\b".into()), r"C:\a\b");
        assert_eq!(shown(r"\\?\UNC\host\share\b".into()), r"\\host\share\b");
        assert_eq!(shown("/a/b".into()), "/a/b");
    }
}

/// 本物の `ReplaceFileW` を、保存の入口（`write_buffer`）から通す。
#[cfg(all(test, windows))]
mod on_windows {
    use super::super::hard_links::{identity, save_to, scratch};
    use std::fs;
    use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, SystemTime};

    const HIDDEN_AND_SYSTEM: u32 = 0x2 | 0x4;
    const SHARE_READ_WRITE: u32 = 0x1 | 0x2; // 消すことと名前を変えることは許さない

    fn run(program: &str, args: &[&str], path: &Path) -> String {
        let out = Command::new(program).arg(path).args(args).output().unwrap();
        assert!(out.status.success(), "{program} {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// そのファイルだけに付いた権利（受け継いだ物には `(I)` が付く）。
    fn own_rules(path: &Path) -> Vec<String> {
        run("icacls", &[], path)
            .lines()
            .filter(|l| l.contains(":(") && !l.contains("(I)"))
            .map(|l| l.trim().to_string())
            .collect()
    }

    fn stream(path: &Path) -> std::path::PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(":probe");
        name.into()
    }

    /// 失われうる物を全部付けたファイル。
    fn marked(path: &Path) -> SystemTime {
        fs::write(path, "a longer old text").unwrap();
        fs::write(stream(path), "kept").unwrap();
        run("icacls", &["/grant", "*S-1-1-0:(R)"], path);
        let created = SystemTime::UNIX_EPOCH + Duration::from_secs(981_158_400); // 2001-02-03
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_created(created))
            .unwrap();
        let out = Command::new("attrib")
            .args(["+h", "+s"])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        created
    }

    fn assert_marks(path: &Path, created: SystemTime, rules: &[String]) {
        let meta = fs::metadata(path).unwrap();
        assert_eq!(
            meta.file_attributes() & HIDDEN_AND_SYSTEM,
            HIDDEN_AND_SYSTEM,
            "隠し・システムの属性"
        );
        assert_eq!(meta.created().unwrap(), created, "作った日時");
        assert_eq!(fs::read(stream(path)).unwrap(), b"kept", "ストリーム");
        assert!(!rules.is_empty(), "権利を付けられていない");
        assert_eq!(own_rules(path), rules, "ファイルだけの権利");
    }

    #[test]
    fn saving_keeps_what_belongs_to_the_file() {
        let (_tmp, dir) = scratch("marks");
        let path = dir.join("note.txt");
        let created = marked(&path);
        let (rules, before) = (own_rules(&path), identity(&path));
        assert_marks(&path, created, &rules); // 付けられていなければ、ここで止まる

        save_to(&path, &["new"]);

        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_ne!(identity(&path), before, "その場書きに落ちている");
        assert_marks(&path, created, &rules);
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "控えか一時ファイルが残った"
        );
    }

    /// 消すことを許さずに開いているプログラムが在ると、置き換えられない。その場に書く。
    #[test]
    fn a_file_another_program_holds_is_written_in_place() {
        let (_tmp, dir) = scratch("held");
        let path = dir.join("note.txt");
        let created = marked(&path);
        let (rules, before) = (own_rules(&path), identity(&path));
        assert_marks(&path, created, &rules); // 付けられていなければ、ここで止まる
        let held = fs::File::options()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .open(&path)
            .unwrap();

        save_to(&path, &["new"]);

        drop(held);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(identity(&path), before, "置き換えている");
        assert_marks(&path, created, &rules);
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "控えか一時ファイルが残った"
        );
    }

    /// 全部を許して開いているプログラム（検索や見張りなど）は、じゃまにならない。
    #[test]
    fn a_file_that_is_only_being_read_is_replaced() {
        let (_tmp, dir) = scratch("read");
        let path = dir.join("note.txt");
        fs::write(&path, "old").unwrap();
        let before = identity(&path);
        let held = fs::File::open(&path).unwrap();

        save_to(&path, &["new"]);

        assert_ne!(identity(&path), before, "その場書きに落ちている");
        assert_eq!(std::io::read_to_string(held).unwrap(), "old");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
    }

    /// 誰にも触らせずに開いているプログラムが在ると、保存は失敗する。中身は元のまま。
    #[test]
    fn a_file_held_for_oneself_is_left_as_it_was() {
        let (_tmp, dir) = scratch("locked");
        let path = dir.join("note.txt");
        fs::write(&path, "old").unwrap();
        let held = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();

        let saved = super::save(&path, b"new", super::replace_file);

        drop(held);
        assert!(saved.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "控えか一時ファイルが残った"
        );
    }

    /// 控えを消せなくても、保存は成功のまま。
    #[test]
    fn a_backup_that_cannot_be_removed_does_not_undo_the_save() {
        let (_tmp, dir) = scratch("stuck");
        let path = dir.join("note.txt");
        fs::write(&path, "old").unwrap();
        let mut held = None;

        super::save(&path, b"new", |new, real, old| {
            super::replace_file(new, real, old)?;
            held = Some(fs::File::options().read(true).share_mode(0).open(old)?);
            Ok(())
        })
        .unwrap();

        assert!(held.is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }
}
