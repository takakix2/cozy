use crate::browse::BrowseTree;
use crate::state::{Cursor, EditorState, FileFormat, LineEnding, TextBuffer};
use atomicwrites::{AllowOverwrite, AtomicFile};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

#[cfg(any(windows, test))]
mod replace;

pub(crate) enum StartupDocument {
    Empty,
    Stdin {
        lines: Vec<String>,
        format: FileFormat,
        truncated: bool,
    },
    File {
        path: PathBuf,
        lines: Vec<String>,
        /// 開いたときのファイルの形。保存でこれを戻す（`FileFormat` を見よ）。
        format: FileFormat,
        /// 書き込みを禁じられているか。⭐ **開いた時点で名乗る**ためにここで測る ——
        /// 保存を押すまで黙っていると、`Ctrl+S` の失敗が唯一の知らせになる（`#7`）。
        read_only: bool,
    },
    Directory {
        // 裏の索引の受け口などを持って大きいので箱に入れる（他の場合と大きさを揃える）。
        tree: Box<BrowseTree>,
    },
    /// 存在するのに読めなかったファイル。**開かない**（＝バッファにも名前にも載せない）。
    /// 🚨 空バッファ＋ファイル名 で開くと、次の `Ctrl+S` が元のバイト列を消す。
    Unreadable {
        message: String,
    },
}

/// 開けなかったときに画面へ出す一文。
///
/// ⚠️ **入口は 2 つある**（起動引数と `Ctrl+O`）。文言が割れると、同じ拒み方をしているのに
/// 利用者には別の事故に見えるので、**必ずここを通す**。
///
/// 🚨 `InvalidData` を素通しすると `stream did not contain valid UTF-8` という
/// **Rust の言い回し**が出る。これは正しいが、利用者は「自分のファイルがどうなったか」を
/// 知りたいのであって stream の話をされても困る。∴ **何が起きなかったか**を言う。
fn cannot_open_message(display: &str, error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::InvalidData {
        // ⚠️ **「UTF-8 でない」とは言えなくなった**（`#4`）—— Shift_JIS も EUC-JP も
        // 開ける。拒んでいるのは「**どの符号化でも往復しない**」＝ 開いても
        // 元のバイトに戻せない形。⭐ 利用者に言うべきは、cozy が何を諦めたかではなく
        // **ファイルがどうなったか**（何も起きていない）。
        format!("Unsupported encoding: {display} (not opened — the file is unchanged)")
    } else {
        format!("Cannot open '{display}': {error}")
    }
}

/// 先頭の `~` をホームへ展開する。
///
/// `$HOME` を先に見て、無ければ `dirs::home_dir()`。⚠️ **Unix ではこの 2 つは一致する**
/// （`dirs` も `$HOME` を読む）ので、順序はバグ対策ではなく **ホストが差し替えた値を明示的に
/// 尊重する**という意思表示。ホストが `HOME` だけ差し替える実装に変わっても追従する。
///
/// なぜ cozy 側で展開するのか: **端末に打つとシェルが `~` を展開してくれるので、通常 cozy は
/// チルダを見ない**。ところが**インプロセスのホスト**（argo が cozy を TUI プロバイダとして
/// 呼ぶ経路）では単語展開を通らず、`~/.ssh/config` が**そのまま**届く。すると
/// `<cwd>/~/.ssh/config` ＝ `~` という名のディレクトリを含む相対パスと解釈され、
/// 親が無いので `Directory not found` で落ちていた（2026-07-30・iOS で実測）。
///
/// 展開するのは **POSIX のチルダ接頭辞**だけ: `~` 単独と `~/…`。`~user` は解決手段が無いので
/// 触らない（そのまま返す）。⚠️ 先頭以外の `~` も触らない —— ファイル名の一部で普通に出る。
pub(crate) fn expand_tilde(path: &str) -> PathBuf {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
    };
    match path {
        "~" => home().unwrap_or_else(|| PathBuf::from(path)),
        _ => match path.strip_prefix("~/") {
            // `~/x` → `<home>/x`。home が分からなければ原文のまま（黙って別の場所に
            // 書くより、呼び出し側のエラーとして見えた方が良い）。
            Some(rest) => home().map_or_else(|| PathBuf::from(path), |h| h.join(rest)),
            None => expand_sandbox_root(path),
        },
    }
}

/// ホストがサンドボックス根を宣言しているとき、**論理絶対パス** `/x` を `<root>/x` にする。
///
/// [`shorten_sandbox_root`] の逆で、対で往復する。宣言が無ければ何もしない。
///
/// ⚠️ **既に根の下にあるパスは触らない。** ホスト（argo）は cozy へ渡す前に自分で翻訳して
/// いるので、`<root>/x` がそのまま届く。ここで無条件に前置すると `<root><root>/x` になる。
/// ⚠️ **相対パスも触らない** —— cwd からの解決はプロセスに任せる。
fn expand_sandbox_root(path: &str) -> PathBuf {
    let Some(root) = crate::runtime_env::sandbox_root() else {
        return PathBuf::from(path);
    };
    let p = PathBuf::from(path);
    if !p.is_absolute() || p.starts_with(&root) {
        return p;
    }
    // `/x` → `<root>/x`（先頭の `/` を剥がして join する）
    root.join(path.trim_start_matches('/'))
}

/// [`expand_sandbox_root`] の逆。根の下のパスを `/…` の形にして**見せる**。
///
/// ⚠️ 呼ぶのは [`shorten_home`] が縮められなかったときだけ —— `$HOME` は根の**下**に
/// 在るので（iOS は `<root>/Documents`）、先に `~` を試さないと `~/x` が `/Documents/x`
/// として出てしまう。**より具体的な方を優先する。**
fn shorten_sandbox_root(path: &str) -> Option<String> {
    let root = crate::runtime_env::sandbox_root()?;
    let root = root.to_str()?;
    let root = root.strip_suffix('/').unwrap_or(root);
    if path == root {
        return Some("/".to_string());
    }
    match path.strip_prefix(root) {
        // 区切りが続くときだけ ＝ 根がパス成分として一致したときだけ縮める。
        Some(rest) if rest.starts_with('/') => Some(rest.to_string()),
        _ => None,
    }
}

/// テストが `HOME` を差し替えるときの直列化ロック。
///
/// ⚠️ **モジュールを跨いで共有する。** `HOME` はプロセス全域で、テストハーネスは同じ
/// プロセスの別スレッドで走るので、モジュールごとにロックを持つと**互いに気づかないまま
/// 取り合う**（片方が戻した値をもう片方が読む）。
#[cfg(test)]
pub(crate) static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`expand_tilde`] の逆。ホームの下にあるパスを `~/…` の形にして**見せる**。
///
/// なぜ要るのか: cozy は開いたファイルを**解決済みの絶対パスで持っている**ので、保存プロンプトは
/// 利用者が打った `~/notes.md` ではなく `/home/you/notes.md` を出す。desktop では冗長なだけだが、
/// **cozy が電話の中（argo）で動くときは致命的**で、ホストが VFS 翻訳した後の
/// `/data/data/com.hsh.mobile/files/notes.md` のような**コンテナパスがそのまま画面に出る**。
/// hsh 側は「物理パスは利用者が絶対に見てはならない不透明なコンテナパス」と決めているので、
/// そこだけ約束が破れていた（2026-08-04 に実機で指摘された）。
///
/// ⚠️ **境界はパス区切りで見る。** `HOME=/home/al` のとき `/home/alice/x` を
/// `~ice/x` にしてはいけない。
/// ⚠️ **`/` をホームとする環境では縮めない** —— 全部が `~/…` になり、`~` が何も意味しなくなる。
/// ⭐ 戻り値は [`expand_tilde`] が受け付ける形（`~` 単独 / `~/…`）だけ ＝ **往復する**。
/// 画面に出す文字列と、保存時に解決される文字列が同じものである、というのがこの対の要件。
pub(crate) fn shorten_home(path: &str) -> String {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .and_then(|h| h.to_str().map(str::to_string))
        // 空や `/` を home とする環境では縮めない（縮めても情報が増えない）。
        .filter(|h| !h.is_empty() && h != "/");
    let Some(home) = home else {
        // ⭐ home が無くても、根が宣言されていれば `/…` には縮められる。
        return shorten_sandbox_root(path).unwrap_or_else(|| path.to_string());
    };
    let home = home.as_str();
    let home = home.strip_suffix('/').unwrap_or(home);
    if path == home {
        return "~".to_string();
    }
    match path.strip_prefix(home) {
        // 区切りが続くときだけ ＝ home がパス成分として一致したときだけ縮める。
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        // ⭐ home の外なら、根の下かどうかを次に試す（`$HOME` は根の**下**に在るので、
        // 順序は「具体的な方が先」）。宣言が無ければ原文のまま。
        _ => shorten_sandbox_root(path).unwrap_or_else(|| path.to_string()),
    }
}

/// パイプから一度に読み込むバイト数の上限（64 MB）。
/// 🚨 パイプは無限ストリーム（`yes | czv`）の可能性があり、無制限に溜めると数秒で RAM を食い尽くす。
pub(crate) const MAX_PIPE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn load_stdin_document<R: std::io::Read>(mut reader: R) -> io::Result<StartupDocument> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let mut take = (&mut reader).take((MAX_PIPE_BYTES + 1) as u64);
    take.read_to_end(&mut bytes)?;

    let truncated = bytes.len() > MAX_PIPE_BYTES;
    if truncated {
        bytes.truncate(MAX_PIPE_BYTES);
    }

    let (content, encoding) = crate::utils::encoding::decode(&bytes);
    let (lines, format) = parse_content_with(&content, encoding);

    Ok(StartupDocument::Stdin {
        lines,
        format,
        truncated,
    })
}

// `czv` の画像分岐が**先に読み切った** stdin のバイト列（`#20`）。
//
// 絵かどうかはマジックバイトでしか決められず、stdin は覗き戻しが効かないので、
// `imageview::startup_source` が全部読む。絵でなかったとき、その戻し先がここ ——
// **set は `host.rs::run_cli_mode` の 1 箇所・take は下の `-` 分岐の 1 箇所だけ**。
// CLI 起動の同一スレッド内の受け渡しで、埋め込みホスト（argotty）はこの道を通らない
// （`CozyConfig` に公開フィールドを足すと、網羅的 struct literal で組んでいる
// argotty の build が lockstep で割れるため、公開面には出さない）。
thread_local! {
    static PREFETCHED_STDIN: std::cell::RefCell<Option<Vec<u8>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "imageview")]
pub(crate) fn set_prefetched_stdin(bytes: Vec<u8>) {
    PREFETCHED_STDIN.with(|slot| *slot.borrow_mut() = Some(bytes));
}

pub(crate) fn load_startup_document(filename: Option<&str>) -> StartupDocument {
    let Some(path) = filename else {
        return StartupDocument::Empty;
    };

    if path == "-" {
        let prefetched = PREFETCHED_STDIN.with(|slot| slot.borrow_mut().take());
        let result = match prefetched {
            Some(bytes) => load_stdin_document(std::io::Cursor::new(bytes)),
            None => load_stdin_document(std::io::stdin()),
        };
        return result.unwrap_or_else(|e| StartupDocument::Unreadable {
            message: format!("Cannot read from stdin: {e}"),
        });
    }

    let expanded = expand_tilde(path);
    let path_ref = expanded.as_path();
    if path_ref.is_dir() {
        return StartupDocument::Directory {
            tree: Box::new(BrowseTree::build(path_ref)),
        };
    }

    // ⚠️ ここは `NotFound`（＝これから作る新規ファイル）と、`InvalidData` や
    // `PermissionDenied`（＝**そこに在るのに読めなかった**既存ファイル）の分かれ目。
    // 以前は両方まとめて空バッファに落としていたので、`cozy sjis.txt` が
    // **新規ファイルを開いたのと画面上まったく同じ**に見え、そのまま保存すると
    // 43 バイトが 6 バイトになった（警告は一度も出ない）。
    // ⚠️ **バイトで読む。** `read_to_string` は UTF-8 でなければ `InvalidData` を返すが、
    // ⭐ `#4` 以降は「UTF-8 でない ＝ 開けない」ではない —— 往復するなら開ける。
    let (lines, format) = match std::fs::read(path_ref) {
        // ⭐ **読み方が決まらなくても開く**（`#10`）。latin-1 として見せ、保存は拒む ——
        // `#3` が守っていたのは「開かない」ではなく「**保存させない**」の方だった。
        Ok(bytes) => {
            let (content, encoding) = crate::utils::encoding::decode(&bytes);
            parse_content_with(&content, encoding)
        }
        // ⭐ 新規ファイルは空で開くのが正しい。cozy の書き味の芯なので変えない。
        // 形は既定（末尾に改行あり）—— 不変条件は「開いたファイル」の話で、
        // まだ存在しないファイルには言うことが無い（`FileFormat::default` を見よ）。
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            (vec![String::new()], FileFormat::default())
        }
        // 🚨 中身を知らないまま名前だけ引き受けると、保存が破壊になる。**引き受けない。**
        Err(e) => {
            return StartupDocument::Unreadable {
                message: cannot_open_message(path, &e),
            };
        }
    };

    // ⚠️ 保持するのは**展開後**のパス。原文（`~/x`）を持つと、後の `save` が
    // また `~` から解き直すことになり、開いた先と保存先がずれうる。
    // ⚠️ 新規ファイル（まだ無い）は読み取り専用ではない。`metadata` が無い側に倒す。
    // ⚠️ `expanded` を move する前に測る。
    let read_only = std::fs::metadata(path_ref)
        .map(|m| is_read_only(&m))
        .unwrap_or(false);

    StartupDocument::File {
        path: expanded,
        lines,
        format,
        read_only,
    }
}

pub(crate) fn build_browse_tree(filename: Option<&PathBuf>, working_dir: &Path) -> BrowseTree {
    let root = existing_browse_root(filename, working_dir);
    let mut tree = BrowseTree::build(&root);
    if let Some(file) = filename {
        tree.select_path(file);
    }
    tree
}

pub fn save(editor: &mut EditorState) -> io::Result<()> {
    let Some(path) = editor.filename.clone() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "No filename set. Use Save As to specify a filename.",
        ));
    };
    let target = editor.resolve_in_working_dir(&path);
    write_buffer(
        editor,
        &target,
        // ⚠️ **`~` に縮めてから出す。** 理由（`: …`）は文の**末尾**に来るので、
        // パスが長いと画面幅で切られて**理由だけが消える** —— 何が起きたか分からない
        // まま「保存できなかった」だけが残る。⭐ 既に在る `shorten_home` を通す。
        &format!(
            "Failed to save '{}'",
            shorten_home(&target.display().to_string())
        ),
    )?;
    mark_saved(editor);
    Ok(())
}

pub fn save_as(editor: &mut EditorState, path: &str) -> io::Result<()> {
    if path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Filename is empty",
        ));
    }

    let path_buf = expand_tilde(path);
    let target = editor.resolve_in_working_dir(&path_buf);
    write_buffer(editor, &target, &format!("Failed to save '{}'", path))?;

    editor.filename = Some(path_buf);
    mark_saved(editor);
    Ok(())
}

pub fn open_file(editor: &mut EditorState, path: &str) -> io::Result<()> {
    if path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Filename is empty",
        ));
    }

    let path_buf = expand_tilde(path);
    // ⚠️ 相対名は **`save` と同じ住所の解き方**で見る。開く側だけプロセスの cwd を見ると、
    // ホストが working_dir を宣言する経路（argo に埋め込まれた cozy）で
    // **開けないのに保存はできる**という食い違いが起きる。desktop では両者は同じ値。
    let target = editor.resolve_in_working_dir(&path_buf);
    if !target.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("File not found: {}", path),
        ));
    }
    if !target.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Not a file: {}", path),
        ));
    }

    // 🚨 読めなければ **開かない**。開いてしまうと、空に見えるバッファと元ファイルの名前が
    // 結びつき、次の保存で中身が消える（起動引数側と同じ事故）。文言も起動側と共有する。
    let bytes = std::fs::read(&target)
        .map_err(|e| io::Error::new(e.kind(), cannot_open_message(path, &e)))?;
    let (content, encoding) = crate::utils::encoding::decode(&bytes);

    let (lines, format) = parse_content_with(&content, encoding);
    editor.buffer = TextBuffer::from_lines_with_format(lines, format);
    // 🚨 **閲覧の席では、開く先が書けるファイルでも `read_only` は下ろさない。**
    //
    // 📏 実機で踏んだ（2026-09-12）: `czv README.md` から `Ctrl+O` で書ける
    // `Cargo.toml` を開くと、**フッタの `[read-only]` が消えた**。
    // ⭐ 編集自体は腕が編集アクションを産まないので**構造で止まったまま**だったが、
    // ⚠️ **約束の表示だけが消える** ＝「見るだけ」と言った利用者に嘘をつく。
    //
    // 📌 ∴ 2 つの理由の **or**。あちらは「書けないファイルだから」、
    // こちらは「**利用者が見るだけだと言ったから**」（`#14`）。
    editor.read_only = editor.view_session
        || std::fs::metadata(&target)
            .map(|m| is_read_only(&m))
            .unwrap_or(false);
    editor.filename = Some(path_buf);
    editor.cursor = Cursor::default();
    editor.modified = false;
    editor.scroll_offset = 0;
    Ok(())
}

/// バッファをファイルへ書き出す。
///
/// 以前はここで `File::create`（＝ `O_TRUNC`）してから1行ずつ書いていた。つまり
/// **ユーザーのファイルを先に空にしてから**書き直していたので、途中で死ぬと
/// **前半だけのファイル**が残る。空になるより悪い —— 空なら壊れたと一目で分かるが、
/// 200行だけのファイルは普通に開けてしまい、後半が消えたことに当分気づかない。
/// `fsync` も無かったので、書いたつもりの行が電源断で消えることもあった。
/// cozy は hsh-ios にも同梱される＝**OS がいつアプリを殺してもおかしくない**環境で走る。
///
/// ## 素朴な「tmp に書いて rename」ではいけない
///
/// エディタは**他人のファイルを預かる**。rename は新しい inode を持ち込むので、素直に
/// やると **symlink を実体ファイルに化けさせる**。`~/.hshrc` を dotfiles リポへ symlink
/// している人が cozy で編集すると、リンクが切れてリポジトリ側が取り残され、しかも編集は
/// 成功して見える（実測で確認した）。ハードリンクや、元ファイルの mode も同様に飛ぶ。
///
/// nano / vim / neovim を実際に測ったところ、**3つとも tmp→rename をしていない**
/// （その場で `O_TRUNC` して書き、`fsync` する。inode・mode・symlink はすべて保たれる）。
/// 安全性は別口——vim の swap ファイル、nano の緊急保存——で買っている。
///
/// ## ここでの方針（vim の `backupcopy=auto` 相当）
///
/// 1. **symlink は先に解決**し、実体のパスを相手にする。リンクは生き残る。
///    **リンク先がまだ無くても**（消した直後・dotfiles リポ未 clone）リンクは潰さない。
/// 2. 通常は**不可分に置換**（tmp を隣に書く → fsync → 親ディレクトリも fsync → rename）。
///    元ファイルの mode は rename の**前に**一時ファイルへ移すので、権限の緩い瞬間が無い。
///    Windows で在るファイルを置き換えるときだけは rename ではなく `ReplaceFileW`（[`replace`]）。
/// 3. **置換してはいけない/できない**ときは、その場書き + `fsync` に落ちる（nano と同じ）:
///    - ハードリンクが張られている（`st_nlink > 1`）——rename は別 inode になり、リンクが切れる。
///      Windows でも同じ。**数が分からなかったとき**もこちらに入れる（`replaceable`）。
///    - 親ディレクトリに書込権が無い（ファイルは書けるがディレクトリは書けない。`/etc` 等）
///      ——rename にはディレクトリの書込権が要るので失敗する。
fn write_buffer(editor: &EditorState, target: &std::path::Path, context: &str) -> io::Result<()> {
    ensure_parent_dir(target)?;

    // symlink の実体を相手にする（リンク自体を rename で潰さないため）。
    let real = resolve_symlink(target);
    if real != target {
        // リンク先の親が無ければ、そこには書けない（黙って作らない）。
        ensure_parent_dir(&real)?;
    }
    let existing = std::fs::metadata(&real).ok();

    // 🚨 **権限は、経路を選ぶ前に見る。**
    //
    // ⚠️ 以前はここに検査が無く、書けるかどうかが**経路の副作用**で決まっていた:
    // `write_atomically` は tmp を **rename** するので、要るのは**親ディレクトリの**
    // 書込権であって**ファイルの**権限ではない ＝ `444` が素通しされた。
    // 一方 `write_in_place` は `File::create` でファイルの権限を通るので `EACCES` で落ちた。
    // ∴ **同じ 444 のファイルが、ハードリンクの有無で書けたり書けなかったりした**
    // （`replaceable()` が `nlink` で経路を選ぶため）。しかも書けた側は `Saved:` と表示した。
    //
    // ⭐ どちらの経路も**それ自体は正しい**（不可分性とリンク保存のための設計）。
    // 直すべきは「検査がどこにも無い」ことなので、**分岐の手前**に置く。
    // 🚨 **読み方が決まっていないものは書かない**（`#10`）。latin-1 で見せてはいるが、
    // それは「読めた」ということではない —— 書き戻す先が無い。
    if !editor.buffer.format.encoding.is_writable() {
        return Err(annotate(
            io::Error::new(
                io::ErrorKind::InvalidData,
                "view only — cozy could not determine this file's encoding",
            ),
            context,
        ));
    }

    if let Some(meta) = existing.as_ref()
        && write_is_refused(&real, meta)
    {
        return Err(annotate(
            io::Error::new(io::ErrorKind::PermissionDenied, "read-only file (chmod +w)"),
            context,
        ));
    }

    let links = link_count(&real, existing.as_ref());
    // Windows の rename は、在るファイルの権利・属性・ストリームを黙って落とす。在るときは別の道
    // （その場書きへ落ちるのも、その中で済ませる）。
    #[cfg(windows)]
    if matches!(links, Ok(1)) {
        return replace::save(&real, &buffer_bytes(editor)?, replace::replace_file)
            .map_err(|e| annotate(e, context));
    }
    if replaceable(links) {
        match write_atomically(editor, &real, existing.as_ref()) {
            Ok(()) => return Ok(()),
            // ディレクトリに書込権が無いと rename できない。ファイル自体は書けることが
            // あるので、諦めずにその場書きへ落ちる（まだ target には触れていない）。
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
            Err(e) => return Err(annotate(e, context)),
        }
    }

    write_in_place(editor, &real).map_err(|e| annotate(e, context))
}

fn annotate(e: io::Error, context: &str) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {}", context, e))
}

/// Replace a file cozy owns (the swap journal) with `bytes`, atomically.
///
/// This is the state-file case, not the user's-document case: no symlink or mode
/// to preserve, because we created the file. A torn swap is worse than no swap —
/// it looks recoverable — so it goes through the same tmp/fsync/rename.
pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    AtomicFile::new(path, AllowOverwrite)
        .write(|f| f.write_all(bytes))
        .map_err(|e| match e {
            atomicwrites::Error::Internal(e) | atomicwrites::Error::User(e) => e,
        })
}

/// 書く相手の実体パスを返す（symlink はリンクでなくリンク先を書く）。
///
/// `canonicalize` は**リンク先が存在しないと失敗する**ので、それだけに頼ると
/// **リンク先を消した直後・dotfiles リポをまだ clone していないマシン**で、
/// rename が symlink を実体ファイルに化けさせる（＝守ったはずのリンクをそこだけ潰す）。
/// リンクが在る限りは `read_link` で行き先を出し、**リンクが指していた場所を書く**。
/// 存在しない普通のパス（新規ファイル）はそのまま返す。
fn resolve_symlink(target: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(target) {
        return real;
    }
    // リンクは在るがリンク先が無い。行き先を解決して、そこを書きに行く。
    if target.is_symlink()
        && let Ok(link) = std::fs::read_link(target)
    {
        if link.is_absolute() {
            return link;
        }
        if let Some(parent) = target.parent() {
            return parent.join(link);
        }
        return link;
    }
    target.to_path_buf()
}

/// rename で置き換えてよいか（ハードリンクの共有先を切り離さないか）。
/// **いま実際に書けないか** —— 推測せず OS に訊く。
///
/// 🚨 以前は mode の write ビットだけで拒んでいた。⭐ それだと **root が `444` のファイルを
/// 開いたときに、書けるのに拒まれる** —— cozy が「書けない」と言う根拠を持っていないのに
/// 言っていたことになる。vim も nano も、そこは OS に任せて書かせる。
///
/// ⭐ **`O_WRONLY` で開いてみるだけ**（`O_TRUNC` は付けないので中身は動かない）。
/// これで root も、ACL も、読み取り専用マウントも、**cozy が数え上げずに**正しく出る。
///
/// ⚠️ **`PermissionDenied` のときだけ拒む。** 開けない理由は他にもあり（ファイル数の上限など）、
/// それを「読み取り専用」と名乗ると**嘘の理由**になる。∴ 判断できないものは**下の経路に渡す**
/// —— そこで本当のエラーが出る。
///
/// ⚠️ **通常ファイル以外は見ない。** FIFO を `O_WRONLY` で開くと**読み手が来るまで止まる**
/// ＝ エディタが固まる。
fn write_is_refused(path: &Path, meta: &std::fs::Metadata) -> bool {
    if !meta.is_file() {
        return false;
    }
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => false,
        Err(e) => e.kind() == io::ErrorKind::PermissionDenied,
    }
}

/// **書くなと印が付いている**ファイルか。⭐ これは**名乗る**ための判定で、
/// 保存を止めるための判定ではない（そちらは [`write_is_refused`]）。
///
/// 📌 見るのは **mode の write ビット**（`0o222`）。∴ **root で開いても `[read-only]` と
/// 名乗る** —— 実際には書けるとしても、そのファイルには印が付いているから。
/// ⚠️ vim の `'readonly'` と同じ立場（名乗るが、権限があるなら書ける）。
///
/// ⚠️ 逆に「他人が所有する 644 で自分には書けない」は**印が無いので名乗らない**。
/// ⭐ それでも保存は [`write_is_refused`] が止める ＝ **名乗りと拒否は別の基準**で、
/// 揃える必要は無い。名乗りは「ファイルの性質」、拒否は「いま書けるか」。
#[cfg(unix)]
pub(crate) fn is_read_only(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o222 == 0
}

#[cfg(not(unix))]
pub(crate) fn is_read_only(meta: &std::fs::Metadata) -> bool {
    meta.permissions().readonly()
}

/// 置き換えて（rename で）よいか。切れて困るハードリンクが**無いと分かった**ときだけ `true`。
///
/// 🚨 **分からなかった（`Err`）ときは置き換えない** —— その場に書く。置き換えてしまうと、
/// リンクが切れたことに誰も気づかない（保存は成功と出て、もう片方の名前だけが古いまま残る）。
/// その場書きで失うのは不可分性だけで、困るのは書いている最中に落ちたとき。起きれば分かる。
fn replaceable(links: io::Result<u64>) -> bool {
    links.is_ok_and(|n| n <= 1)
}

/// このファイルを指す名前の数。まだ無いファイルは 0。
#[cfg(unix)]
fn link_count(_real: &Path, existing: Option<&std::fs::Metadata>) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(existing.map_or(0, |m| m.nlink()))
}

/// 📌 標準の `MetadataExt::number_of_links` は安定版に無い（`windows_by_handle`・rust#63010）ので、
/// 同じ API（`GetFileInformationByHandle`）を `winapi-util` から呼ぶ（`ignore` 経由で前から居る crate）。
///
/// ⚠️ 中身を読む権利は求めない（`access_mode(0)`）—— 要るのは属性だけで、ほかのプログラムが
/// 読み書きを独占しているファイルでも数えられる。
#[cfg(windows)]
fn link_count(real: &Path, _existing: Option<&std::fs::Metadata>) -> io::Result<u64> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = match std::fs::OpenOptions::new().access_mode(0).open(real) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    match winapi_util::file::information(&file)?.number_of_links() {
        // 名前で開けたのに 0 本 ＝ ファイルシステムが数を答えていない。
        0 => Err(io::Error::other("the link count is not reported")),
        n => Ok(n),
    }
}

#[cfg(not(any(unix, windows)))]
fn link_count(_real: &Path, existing: Option<&std::fs::Metadata>) -> io::Result<u64> {
    match existing {
        None => Ok(0),
        Some(_) => Err(io::ErrorKind::Unsupported.into()),
    }
}

/// バッファを**バイト列として**書き下す。行の区切りと、末尾の終端はここでだけ決まる。
///
/// 🚨 **書き出しの経路は 2 つある**（`write_atomically` と `write_in_place`）。以前は
/// どちらも `writeln!` のループを各自に持っていたので、**片方だけ直すと、書込権の都合で
/// もう片方へ落ちた人にだけ古い挙動が残る**（しかも本人には保存が成功して見える）。
/// ∴ 綴りはここ 1 箇所に置く。
///
/// ⚠️ `writeln!` を使わないのは、それが**常に**終端するから。終端するかどうかは
/// バッファではなく**開いたファイル**が決める（`FileFormat::final_newline`）。
fn write_lines<W: io::Write>(out: &mut W, editor: &EditorState) -> io::Result<()> {
    out.write_all(&buffer_bytes(editor)?)
}

/// バッファを、**読んだときと同じ符号化**のバイト列にする。
///
/// ⚠️ 行の区切りと終端は**文字列のうちに**決め、符号化は**最後に一度**かける ——
/// 逆にすると、区切りのバイト（`\r\n`）まで符号化を通すことになる。
/// ⭐ Shift_JIS でも EUC-JP でも ASCII 域はそのままなので今は同じ結果になるが、
/// **同じ結果になる理由が偶然**なのは、次に UTF-16 を足した日に壊れる形。
///
/// 🚨 **その符号化で書けない字があったら書かない。** 黙って `?` に落とすと
/// 「保存できた」と言いながら中身が変わる —— `#3` が塞いだのと同じ形。
fn buffer_bytes(editor: &EditorState) -> io::Result<Vec<u8>> {
    let sep = match editor.buffer.format.line_ending {
        crate::state::LineEnding::Lf => "\n",
        crate::state::LineEnding::CrLf => "\r\n",
    };
    let mut text = editor.buffer.lines.join(sep);
    if editor.buffer.format.final_newline {
        text.push_str(sep);
    }
    editor.buffer.format.encoding.encode(&text).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "cannot be written as {} — the file was not changed",
                editor
                    .buffer
                    .format
                    .encoding
                    .label()
                    .unwrap_or("this encoding")
            ),
        )
    })
}

/// tmp → fsync → 親ディレクトリ fsync → rename。読み手には保存前か保存後しか見えない。
fn write_atomically(
    editor: &EditorState,
    real: &Path,
    existing: Option<&std::fs::Metadata>,
) -> io::Result<()> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        // `st_mode` にはファイル種別のビットも乗っている。Linux/macOS の chmod は黙って
        // 落とすが、POSIX では permission bits 以外の扱いは未規定なので手前で削る。
        existing.map(|m| m.permissions().mode() & 0o7777)
    };
    #[cfg(not(unix))]
    let _ = existing;

    AtomicFile::new(real, AllowOverwrite)
        .write(|file| {
            {
                let mut out = BufWriter::new(&mut *file);
                write_lines(&mut out, editor)?;
                out.flush()?;
            }
            // rename の**前に** mode を移す。後から chmod すると、その一瞬だけ
            // 権限の緩いファイルが見える（0600 のファイルを預かっている場合に困る）。
            #[cfg(unix)]
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            }
            Ok(())
        })
        .map_err(|e| match e {
            atomicwrites::Error::Internal(e) | atomicwrites::Error::User(e) => e,
        })
}

/// その場で切って書き、`fsync` する（nano と同じ）。不可分ではないが、inode・mode・
/// ハードリンクを保つ。**置換が使えない相手にだけ**使う。
fn write_in_place(editor: &EditorState, real: &Path) -> io::Result<()> {
    let mut file = File::create(real)?;
    {
        let mut out = BufWriter::new(&mut file);
        write_lines(&mut out, editor)?;
        out.flush()?;
    }
    // 書いたバイトをディスクに載せる。cozy にはこれすら無かった。
    file.sync_all()
}

/// 「保存先の親ディレクトリが無い」を、**文字列ではなく型で**運ぶ。
///
/// 呼び出し側（reducer）はこれを見て「作りますか」の一行を出す。⚠️ メッセージ本文の
/// 一致で判定すると、**文言を直した瞬間に静かに壊れる**（オファーが出なくなり、
/// 利用者にはただのエラーに戻る＝テストも文言を写していれば一緒に緑のまま）。
#[derive(Debug)]
pub struct MissingParent(pub PathBuf);

impl std::fmt::Display for MissingParent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 従来の文言を保つ（この文字列を読んでいる利用者・ログが在りうる）。
        write!(f, "Directory not found:{}", self.0.display())
    }
}

impl std::error::Error for MissingParent {}

/// 保存が「親ディレクトリが無い」で止まり、**利用者の一行の答えを待っている**状態。
///
/// 形は swap 復元のオファー（`swap::Recovery`）に揃えてある —— 一行・2 キー・
/// それ以外は無視。vim の swap ダイアログのような壁は作らない。
///
/// ⚠️ **黙って作らない**（`write_buffer` の方針）と、**mkdir -p のためにエディタを
/// 抜けさせない**（cozy は comfort-first で、しかも iOS では抜けた先のシェルが狭い）の
/// 両方を満たすのがこの形。
pub struct CreateDirOffer {
    /// 作るべきディレクトリ（欠けている親）。
    pub dir: PathBuf,
    /// 止まった保存を**そのまま**やり直すための、呼ばれたときの名前。
    /// ⚠️ 保存先を自前で組み直さないのが肝 —— 組み直すと `save`/`save_as` の
    /// 解決規則と 2 実装になり、片方だけ直る。
    pub fname: String,
    /// Ctrl+X（保存して終了）から来たか。作って保存できたら、その意図どおり終了する。
    pub and_exit: bool,
}

/// `e` が「親ディレクトリが無い」なら、その作るべきディレクトリを返す。
///
/// ⚠️ `write_buffer` の `annotate` は `io::Error` を**文字列に潰す**ので、payload を
/// 残したまま返せるのは `ensure_parent_dir` が `?` で直に上げる経路だけ。
/// 逆に言えば、annotate を通った先でこれを呼んでも `None` になる（＝取り違えない）。
#[must_use]
pub fn missing_parent_of(e: &io::Error) -> Option<PathBuf> {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<MissingParent>())
        .map(|m| m.0.clone())
}

fn ensure_parent_dir(target: &std::path::Path) -> io::Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            MissingParent(parent.to_path_buf()),
        ));
    }
    Ok(())
}

fn mark_saved(editor: &mut EditorState) {
    editor.last_saved_id = editor.undo_stack.len();
    editor.modified = false;
    // The file on disk now says what the buffer says: nothing left to recover.
    crate::swap::remove(editor);
    // Save As points at a different file, so the swap must follow the target.
    editor.swap_path = crate::swap::path_for(editor);
}

fn existing_browse_root(filename: Option<&PathBuf>, working_dir: &Path) -> PathBuf {
    let mut current = filename
        .and_then(|path| path.parent())
        .map(PathBuf::from)
        .unwrap_or_else(|| working_dir.to_path_buf());

    while !current.exists() {
        if !current.pop() || current.as_os_str().is_empty() {
            return working_dir.to_path_buf();
        }
    }

    current
}

/// 読んだ内容を、**行**と**形**に分ける。
///
/// ⚠️ 2 つを一緒に返すのは意図的。別々の関数にすると、片方だけ呼ぶ経路が生まれる
/// （実際、開く入口は起動引数と `Ctrl+O` の 2 つある）。**内容を読んだ場所では、
/// 必ず両方が手に入る**形にしておく。
/// 符号化まで決まっている場合の入口。⚠️ 行末も終端も**復号したあとの文字列**に
/// 対する事実なので、符号化は**先に**決まっていなければならない。
fn parse_content_with(
    content: &str,
    encoding: crate::utils::encoding::FileEncoding,
) -> (Vec<String>, FileFormat) {
    let format = FileFormat::detect_with_encoding(content, encoding);

    // 🚨 `str::lines()` は使えない。あれは**行末の `\r` を必ず 1 つ剥がす**ので、
    // 行末が混在したファイルでは `\r` が本文の一部だったのか区切りの片割れだったのかを
    // **問わずに**剥がす（`a\r\nb\nc\r\n` の `a\r` が `a` になり、保存で消える）。
    // ∴ 割るのは `\n` だけにして、剥がすかどうかは測った形に従わせる。
    let mut lines: Vec<String> = content.split('\n').map(|s| s.to_string()).collect();

    // `split` は終端の**後ろ**にも空の要素を残す。終端が在るなら、それは行ではない。
    if format.final_newline {
        lines.pop();
    }

    // 全行 CRLF だったときだけ、区切りの片割れを剥がして覚える。⚠️ それ以外では
    // `\r` は**本文の文字**なので触らない —— 触ると混在ファイルが寄る。
    if format.line_ending == LineEnding::CrLf {
        for line in &mut lines {
            if line.ends_with('\r') {
                line.pop();
            }
        }
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    (lines, format)
}

#[cfg(test)]
mod tilde_tests {
    use super::*;

    // ここで固定しているのは **「先頭の `~` が展開されること」**。それだけ。
    //
    // 2026-07-30 に iOS で踏んだ穴: 端末に打つとシェルが `~` を展開するので、cozy は普段
    // チルダを見ない。ところが argo が cozy を **インプロセスの TUI プロバイダ**として呼ぶ経路は
    // 単語展開を通らず、`~/.ssh/config` が**そのまま**届いていた。cozy に展開は
    // **1 行も無かった**ので `<cwd>/~/.ssh/config`（`~` という名のディレクトリを含む相対パス）と
    // 解釈され、親が無いので `Directory not found` になっていた。
    //
    // ⚠️ **`$HOME` を `dirs::home_dir()` より先に見るのは「明示のため」で、バグの原因ではない。**
    // 最初は「iOS では両者が別の場所を指す」と考えて、それを固定するテストを書いた ——
    // **が、カナリアが鳴らなかった**。Unix（iOS を含む）の `dirs::home_dir()` は
    // まず `$HOME` を読むので、**両者は一致する**。テストは差を検出できていなかった。
    // ∴ ここが主張できるのは「展開する」ことだけ。⚠️ 展開そのものを外すと 2 本落ちる（実測）。

    /// `HOME` を差し替えて `f` を走らせ、必ず元に戻す。
    /// ⚠️ ロックは `file_io::HOME_LOCK`（モジュール跨ぎで共有・上の doc）。
    fn with_home<T>(home: &str, f: impl FnOnce() -> T) -> T {
        let _guard = super::HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let original = std::env::var_os("HOME");
        // SAFETY: HOME_LOCK で直列化済み。この区間で他スレッドは env を触らない。
        unsafe { std::env::set_var("HOME", home) };
        let out = f();
        unsafe {
            match original {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
        out
    }

    /// `HOME` と `COZY_SANDBOX_ROOT` を同時に敷いて `f` を走らせ、必ず元に戻す。
    /// ⚠️ ロックは `HOME_LOCK` を共用する（どちらもプロセス全域の env なので）。
    fn with_sandbox<T>(root: &str, home: &str, f: impl FnOnce() -> T) -> T {
        let _guard = super::HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (oh, or_) = (
            std::env::var_os("HOME"),
            std::env::var_os("COZY_SANDBOX_ROOT"),
        );
        // SAFETY: HOME_LOCK で直列化済み。
        unsafe {
            std::env::set_var("HOME", home);
            std::env::set_var("COZY_SANDBOX_ROOT", root);
        }
        let out = f();
        unsafe {
            match oh {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
            match or_ {
                Some(v) => std::env::set_var("COZY_SANDBOX_ROOT", v),
                None => std::env::remove_var("COZY_SANDBOX_ROOT"),
            }
        }
        out
    }

    #[test]
    fn a_path_outside_home_is_shown_from_the_sandbox_root() {
        // ⭐ **`cozy /notes.md` のための対**。`$HOME` の下は `~` で縮むが、その外側
        // （コンテナ直下）は縮めようがなく、保存プロンプトに物理パスが出ていた。
        // iOS の形をそのまま敷く: 根＝コンテナ、`$HOME` はその下の `Documents`。
        with_sandbox("/private/container", "/private/container/Documents", || {
            // home の外 ＝ 根からの論理パスで見せる
            assert_eq!(shorten_home("/private/container/notes.md"), "/notes.md");
            assert_eq!(shorten_home("/private/container/Library/x"), "/Library/x");
            assert_eq!(shorten_home("/private/container"), "/");
            // ⭐ **home の下は今までどおり `~`** —— 根より具体的な方を優先する。
            // これが逆だと `~/notes.md` が `/Documents/notes.md` として出る。
            assert_eq!(
                shorten_home("/private/container/Documents/notes.md"),
                "~/notes.md"
            );
            // 根の外は触らない（縮めすぎの否定）
            assert_eq!(shorten_home("/etc/hosts"), "/etc/hosts");
            // 成分単位でしか一致させない
            assert_eq!(
                shorten_home("/private/container-2/x"),
                "/private/container-2/x"
            );
        });
    }

    #[test]
    fn the_sandbox_root_round_trips() {
        // ⭐ 画面に出す文字列は、保存時に解決される文字列と同じ場所を指す必要がある。
        with_sandbox("/private/container", "/private/container/Documents", || {
            for original in [
                "/private/container/notes.md",
                "/private/container/Library/x",
                "/private/container/Documents/notes.md",
            ] {
                let shown = shorten_home(original);
                assert_eq!(
                    expand_tilde(&shown),
                    PathBuf::from(original),
                    "{shown} must resolve back to {original}"
                );
            }
        });
    }

    #[test]
    fn an_already_physical_path_is_not_prefixed_twice() {
        // ⚠️ ホスト（argo）は cozy へ渡す前に自分で翻訳しているので `<root>/x` が届く。
        // それを無条件に前置すると `<root><root>/x` になる。
        with_sandbox("/private/container", "/private/container/Documents", || {
            assert_eq!(
                expand_tilde("/private/container/notes.md"),
                PathBuf::from("/private/container/notes.md")
            );
            // 相対パスも触らない
            assert_eq!(expand_tilde("notes.md"), PathBuf::from("notes.md"));
        });
    }

    #[test]
    fn without_a_declared_root_nothing_is_translated() {
        // ⭐ **desktop のカナリア**。宣言が無ければ `/…` は `/…` のまま。
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(shorten_home("/etc/hosts"), "/etc/hosts");
            assert_eq!(expand_tilde("/etc/hosts"), PathBuf::from("/etc/hosts"));
        });
    }

    #[test]
    fn a_path_under_home_is_shown_with_a_tilde() {
        // ⭐ **表示方向**。cozy は解決済みの絶対パスを持っているので、これが無いと
        // 保存プロンプトが `/home/you/notes.md` を出す —— argo の中では
        // `/data/data/com.hsh.mobile/files/notes.md` という**コンテナパスが画面に出る**。
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(shorten_home("/tmp/cozy-home-test/notes.md"), "~/notes.md");
            assert_eq!(shorten_home("/tmp/cozy-home-test"), "~");
        });
    }

    #[test]
    fn shorten_home_only_matches_whole_path_components() {
        // ⚠️ `HOME=/tmp/cozy-home-test` で `/tmp/cozy-home-testing/x` を
        // `~ing/x` にしてはいけない。前方一致だけで判定すると必ずこれを踏む。
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(
                shorten_home("/tmp/cozy-home-testing/x"),
                "/tmp/cozy-home-testing/x"
            );
            // home の外は素通り。
            assert_eq!(shorten_home("/etc/hosts"), "/etc/hosts");
            // 相対パスも素通り（そのまま見せるのが正しい）。
            assert_eq!(shorten_home("notes.md"), "notes.md");
        });
    }

    #[test]
    fn a_root_home_is_never_shortened() {
        // `HOME=/` の環境で縮めると**全部が `~/…`** になり、`~` が何も意味しなくなる。
        with_home("/", || {
            assert_eq!(shorten_home("/etc/hosts"), "/etc/hosts");
        });
    }

    #[test]
    fn shortening_and_expanding_are_a_round_trip() {
        // ⭐ **対であることが要件**。画面に出す文字列は、保存時に解決される文字列と
        // 同じ場所を指していなければならない（利用者はこの buffer をそのまま編集する）。
        with_home("/tmp/cozy-home-test", || {
            for original in [
                "/tmp/cozy-home-test/notes.md",
                "/tmp/cozy-home-test/a/b/c.txt",
                "/tmp/cozy-home-test",
            ] {
                let shown = shorten_home(original);
                assert_eq!(
                    expand_tilde(&shown),
                    PathBuf::from(original),
                    "{shown} must resolve back to {original}"
                );
            }
        });
    }

    #[test]
    fn tilde_slash_expands_to_home() {
        // ⚠️ カナリア: expand_tilde の展開を外すと `~/.ssh/config` がそのまま残って落ちる（実測）。
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(
                expand_tilde("~/.ssh/config"),
                PathBuf::from("/tmp/cozy-home-test/.ssh/config")
            );
        });
    }

    #[test]
    fn bare_tilde_is_the_home_itself() {
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(expand_tilde("~"), PathBuf::from("/tmp/cozy-home-test"));
        });
    }

    #[test]
    fn tilde_user_is_left_alone() {
        // `~alice` を解決する手段が無い。勝手に別の場所へ向けるより原文のまま渡す。
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(expand_tilde("~alice/x"), PathBuf::from("~alice/x"));
        });
    }

    #[test]
    fn a_tilde_that_is_not_a_prefix_is_left_alone() {
        // ファイル名の中の `~` は普通に出る（バックアップ名など）。触らない。
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(expand_tilde("notes~"), PathBuf::from("notes~"));
            assert_eq!(expand_tilde("dir/~/x"), PathBuf::from("dir/~/x"));
        });
    }

    #[test]
    fn ordinary_paths_are_untouched() {
        with_home("/tmp/cozy-home-test", || {
            assert_eq!(expand_tilde("notes.md"), PathBuf::from("notes.md"));
            assert_eq!(expand_tilde("/etc/hosts"), PathBuf::from("/etc/hosts"));
        });
    }
}

#[cfg(all(test, unix))]
mod write_buffer_tests {
    use super::*;
    use crate::state::{EditorState, TextBuffer};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    /// 一時ディレクトリ（`TempDir` の drop で消える・名前はテストごとに一意。browse の慣習に揃える）。
    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("cozy_write_test_{name}_"))
            .tempdir()
            .unwrap();
        let base = tmp.path().to_path_buf();
        (tmp, base)
    }

    fn editor_with(lines: &[&str]) -> EditorState {
        let mut editor = EditorState::new(None);
        editor.buffer = TextBuffer::from_lines(lines.iter().map(|s| s.to_string()).collect());
        editor
    }

    fn save_to(path: &Path, lines: &[&str]) {
        write_buffer(&editor_with(lines), path, "test").unwrap();
    }

    /// リンク先がまだ無い symlink（リンク先を消した直後・dotfiles リポ未 clone）でも、
    /// **リンクを食い潰さずリンク先に書く**。`canonicalize` は dangling で失敗するので、
    /// それだけに頼っているとここだけ素朴な rename に落ちてリンクが実体化する。
    #[test]
    fn editing_through_a_dangling_symlink_keeps_the_link() {
        let (_tmp, dir) = scratch("dangling");
        fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let real = dir.join("dotfiles/hshrc"); // まだ存在しない
        let link = dir.join("hshrc");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        save_to(&link, &["edited"]);

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlink が実体ファイルに置き換わった"
        );
        assert_eq!(
            fs::read_to_string(&real).unwrap(),
            "edited\n",
            "リンク先に書けていない"
        );
    }

    /// 相対リンクも同じ（リンクのある場所を基準に解決する）。
    #[test]
    fn editing_through_a_relative_dangling_symlink_keeps_the_link() {
        let (_tmp, dir) = scratch("dangling_relative");
        fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let link = dir.join("hshrc");
        std::os::unix::fs::symlink("dotfiles/hshrc", &link).unwrap();

        save_to(&link, &["edited"]);

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(dir.join("dotfiles/hshrc")).unwrap(),
            "edited\n"
        );
    }

    /// リンク先の**親ディレクトリ**が無いときは、黙って作らずに断る
    /// （`ensure_parent_dir` の流儀＝エディタは勝手にディレクトリを生やさない）。
    #[test]
    fn a_dangling_symlink_into_a_missing_directory_is_refused() {
        let (_tmp, dir) = scratch("dangling_no_parent");
        let link = dir.join("hshrc");
        std::os::unix::fs::symlink(dir.join("no_such_dir/hshrc"), &link).unwrap();

        let err = write_buffer(&editor_with(&["edited"]), &link, "test").unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "断ったのに symlink を壊している"
        );
    }

    /// `~/.hshrc` を dotfiles リポへ symlink している人が cozy で編集しても、
    /// **リンクが実体ファイルに化けない**（素朴な rename はここで壊す）。
    #[test]
    fn editing_through_a_symlink_keeps_the_link() {
        let (_tmp, dir) = scratch("symlink");
        fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let real = dir.join("dotfiles/hshrc");
        fs::write(&real, "original\n").unwrap();
        let link = dir.join("hshrc");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        save_to(&link, &["edited"]);

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlink が実体ファイルに置き換わった"
        );
        // 編集がリンク先＝リポジトリ側に届いていること（届かないと黙って乖離する）
        assert_eq!(fs::read_to_string(&real).unwrap(), "edited\n");
    }

    /// 預かったファイルの mode を変えない（0600 の rc が 0664 になって漏れない）。
    #[test]
    fn preserves_the_mode_of_the_file_it_was_given() {
        let (_tmp, dir) = scratch("mode");
        let path = dir.join("secret.conf");
        fs::write(&path, "old\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        save_to(&path, &["new"]);

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "mode が rename で飛んだ");
    }

    /// ハードリンクされたファイルは rename すると相方が取り残される。
    /// その場書きへ落ちて inode を保つ（nano と同じ振る舞い）。
    #[test]
    fn hardlinked_file_stays_the_same_inode() {
        let (_tmp, dir) = scratch("hardlink");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, "old\n").unwrap();
        fs::hard_link(&a, &b).unwrap();
        let ino = fs::metadata(&a).unwrap().ino();

        save_to(&a, &["new"]);

        assert_eq!(
            fs::metadata(&a).unwrap().ino(),
            ino,
            "inode が変わった＝リンクが切れた"
        );
        assert_eq!(
            fs::read_to_string(&b).unwrap(),
            "new\n",
            "相方に反映されていない"
        );
    }

    /// 普通のファイルは rename で置換される（＝保存中の姿が観測されない）。
    #[test]
    fn plain_file_is_replaced_by_rename() {
        let (_tmp, dir) = scratch("plain");
        let path = dir.join("note.md");
        fs::write(&path, "old\n").unwrap();
        let ino = fs::metadata(&path).unwrap().ino();

        save_to(&path, &["new", "lines"]);

        assert_ne!(
            fs::metadata(&path).unwrap().ino(),
            ino,
            "その場書きに落ちている"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\nlines\n");
    }

    /// 一時ファイルを置き去りにしない（`.note.md.tmp` が残ると壊れて見える）。
    #[test]
    fn leaves_no_temp_file_behind() {
        let (_tmp, dir) = scratch("strays");
        save_to(&dir.join("note.md"), &["x"]);

        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != "note.md")
            .collect();
        assert!(names.is_empty(), "残骸: {names:?}");
    }

    /// 新規ファイルもちゃんと作れる（存在しないので canonicalize は失敗する経路）。
    #[test]
    fn creates_a_new_file() {
        let (_tmp, dir) = scratch("new");
        let path = dir.join("fresh.md");
        save_to(&path, &["hello"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello\n");
    }
}

/// 🚨 **「読めないファイルを保存させない」ことの網**（旧: 開かないことの網）。
///
/// ⚠️ **主語が変わった**（`#10`・2026-08-27）。`#3` は「読めないファイルは開かない」
/// と書いていたが、⭐ **本当に守っていたのは「保存させない」の方**だった ——
/// 壊す経路は保存であって、開くことではない。
/// ∴ いまは **latin-1 として見せて開き、保存で拒む**（`[view only]`）。
/// 📌 この網が測るのも「開かない」から「**書けない**」へ移した。
///
/// 🚨 **陽性対照が要る。** 「空バッファで開いた」は**正しい新規ファイルの場合も真**なので、
/// 空かどうかを見るだけでは何も固定できない。∴ `NotFound` と `InvalidData` を**両方**撃ち、
/// **振る舞いが分かれること**を見る。
///
/// ⭐ そして肝心の「壊れないこと」は**バイト列で**確かめる。画面側の assert では捕まらない
/// —— 事故は「画面が空に見える」ことではなく「保存でファイルが縮む」ことだった。
/// ハードリンクの扱い。⭐ **どの OS でも同じテストが走る**（`write_buffer_tests` は unix だけ）。
#[cfg(test)]
mod hard_links {
    use super::*;
    use crate::state::{EditorState, TextBuffer};
    use std::fs;

    pub(super) fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("cozy_links_test_{name}_"))
            .tempdir()
            .unwrap();
        let base = tmp.path().to_path_buf();
        (tmp, base)
    }

    pub(super) fn save_to(path: &Path, lines: &[&str]) {
        let mut editor = EditorState::new(None);
        editor.buffer = TextBuffer::from_lines(lines.iter().map(|s| s.to_string()).collect());
        write_buffer(&editor, path, "test").unwrap();
    }

    fn links(path: &Path) -> u64 {
        link_count(path, fs::metadata(path).ok().as_ref()).unwrap()
    }

    /// ファイルそのものの番号（名前が変わっても同じ・置き換えると変わる）。
    pub(super) fn identity(path: &Path) -> u64 {
        #[cfg(unix)]
        return std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
        #[cfg(windows)]
        return winapi_util::file::information(File::open(path).unwrap())
            .unwrap()
            .file_index();
    }

    /// 編集は、もう片方の名前からも読めなければならない。前より短い中身にして、
    /// 古い尻尾が残らないことも見る。
    #[test]
    fn saving_a_hard_linked_file_reaches_its_other_name() {
        let (_tmp, dir) = scratch("linked");
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        fs::write(&a, "a longer first version\n").unwrap();
        fs::hard_link(&a, &b).unwrap();
        assert_eq!(links(&a), 2);

        save_to(&a, &["new"]);

        assert_eq!(fs::read_to_string(&b).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(&a).unwrap(), "new\n");
        assert_eq!((links(&a), links(&b)), (2, 2), "リンクが切れた");
    }

    /// リンクの無いファイルは、今までどおり置き換わる（その場書きに落ちていない）。
    #[test]
    fn saving_an_unlinked_file_still_replaces_it() {
        let (_tmp, dir) = scratch("single");
        let path = dir.join("note.md");
        fs::write(&path, "old\n").unwrap();
        assert_eq!(links(&path), 1);
        let before = identity(&path);

        save_to(&path, &["new"]);

        assert_ne!(identity(&path), before, "その場書きに落ちている");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(links(&path), 1);
    }

    #[test]
    fn only_a_count_that_is_known_to_be_harmless_allows_replacing() {
        assert!(replaceable(Ok(0)), "新規ファイル");
        assert!(replaceable(Ok(1)));
        assert!(!replaceable(Ok(2)));
        assert!(
            !replaceable(Err(io::ErrorKind::PermissionDenied.into())),
            "数が分からないのに置き換えている"
        );
    }

    #[test]
    fn a_file_that_does_not_exist_yet_has_no_links() {
        let (_tmp, dir) = scratch("missing");
        assert_eq!(links(&dir.join("new.txt")), 0);
    }
}

#[cfg(test)]
mod refusing_unreadable_files {
    use super::*;
    use crate::state::EditorState;
    use std::fs;

    /// **どの候補でも往復しない**バイト列。∴ cozy はこれを開かない。
    ///
    /// ⚠️ **検体は 2026-08-27 に差し替えた。** それまでは Shift_JIS の日本語を使っていたが、
    /// ⭐ `#4` で **Shift_JIS は開けるようになった**（往復検査を通るので）。
    /// ∴ 同じバイト列では「開かない」を測れない —— この網が守っているのは
    /// 「Shift_JIS を拒む」ではなく「**返せない形は開かない**」の方だから。
    /// 📌 Shift_JIS が開けて往復することは `#4` 側の網（`legacy_encodings`）が持つ。
    const UNREADABLE: &[u8] = &[0xff, 0xfe, 0x80, 0x81, 0x0a];

    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("cozy_open_test_{name}_"))
            .tempdir()
            .unwrap();
        let base = tmp.path().to_path_buf();
        (tmp, base)
    }

    /// ⚠️ **env を読むテストは、env を書くテストと直列化する。**
    /// `expand_tilde` は `HOME` と `COZY_SANDBOX_ROOT` を読むので、それを差し替える
    /// `tilde_tests` と並走すると**絶対パスに根が前置される** ——
    /// `/var/…/sjis.txt` が `/private/container/var/…/sjis.txt` になり、
    /// そこには何も無いので `NotFound` ＝ **「新規ファイル」に化ける**。
    /// 🚨 これを踏むと網が「壊さないこと」ではなく**運**を測る（8 回中 2 回落ちた）。
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sjis_file(dir: &Path) -> PathBuf {
        let path = dir.join("unreadable.txt");
        fs::write(&path, UNREADABLE).unwrap();
        path
    }

    // ── 起動引数（`cozy <file>`）─────────────────────────────────────────

    /// 陽性対照。**新規ファイルは今までどおり空で開く** —— これを壊すと `cozy newfile.md` が
    /// 死ぬ。分岐の片側だけ直して満足しないための対照。
    #[test]
    fn a_brand_new_file_still_opens_empty_with_its_name() {
        let _guard = env_guard();
        let (_tmp, dir) = scratch("new_file");
        let path = dir.join("does-not-exist-yet.md");
        match load_startup_document(path.to_str()) {
            StartupDocument::File {
                path: p,
                lines,
                format,
                read_only,
            } => {
                assert_eq!(lines, vec![String::new()]);
                assert_eq!(p, path, "新規は**名前を引き受ける**（保存先になる）");
                assert!(
                    format.final_newline,
                    "新規ファイルは改行で終わる（Unix の慣習・`FileFormat::default`）"
                );
                assert!(
                    !read_only,
                    "まだ無いファイルは読み取り専用ではない（`metadata` が無い側に倒す）"
                );
            }
            _ => panic!("新規ファイルは File で開かれなければならない"),
        }
    }

    /// 事故の本体。**読めないファイルは開かない**（＝ `File` にならない）。
    #[test]
    fn a_file_in_no_supported_encoding_opens_as_view_only() {
        let _guard = env_guard();
        let (_tmp, dir) = scratch("startup_view");
        let path = sjis_file(&dir);
        match load_startup_document(path.to_str()) {
            StartupDocument::File { format, lines, .. } => {
                assert!(
                    !format.encoding.is_writable(),
                    "読み方が決まらないのに編集可にしている"
                );
                assert_eq!(format.encoding.label(), Some("view only"));
                assert!(!lines.is_empty(), "中身を見せていない");
            }
            _ => panic!("`#10` 以降は開く（保存で止める）"),
        }
        assert_eq!(
            fs::read(&path).unwrap(),
            UNREADABLE,
            "開いただけで触っている"
        );
    }
    #[test]
    fn typing_and_saving_a_view_only_file_cannot_touch_it() {
        let _guard = env_guard();
        let (_tmp, dir) = scratch("view_save");
        let path = sjis_file(&dir);
        let mut editor = EditorState::new(path.to_str().map(str::to_string));
        // ⭐ 開けてはいる（`#10`）。⚠️ しかし保存は通らない。
        assert!(!editor.buffer.format.encoding.is_writable());
        editor.buffer.lines[0].push_str("ZZZ");
        let err =
            write_buffer(&editor, &path, "test").expect_err("view only なのに保存できてしまった");
        // ⚠️ **入口の検査が効いていることまで測る。** `encode` 側の `None` でも
        // 保存は止まるので、「止まった」だけでは**どちらが効いたか分からない** ——
        // 入口を外しても緑のままになる（実際に陰性対照で通ってしまった）。
        // ⭐ 入口だけが言う文言で確かめる。
        assert!(
            err.to_string().contains("could not determine"),
            "入口の検査が効いていない（`encode` 側の防御だけで止まっている）: {err}"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            UNREADABLE,
            "元のバイト列が変わっている"
        );
    }
    #[test]
    fn ctrl_o_still_calls_a_missing_file_missing() {
        let _guard = env_guard();
        let (_tmp, dir) = scratch("open_missing");
        let mut editor = EditorState::new(None);
        editor._working_dir = dir.clone();

        let err = open_file(&mut editor, "nope.md").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("File not found"), "{err}");
    }

    /// 読めない理由を **UTF-8 の話として**言う。
    /// ⚠️ 以前は `stream did not contain valid UTF-8` という Rust の言い回しが出ていた。
    #[test]
    fn ctrl_o_opens_an_unsupported_file_as_view_only() {
        let _guard = env_guard();
        let (_tmp, dir) = scratch("open_view");
        let path = sjis_file(&dir);
        let mut editor = EditorState::new(None);
        editor._working_dir = dir.clone();

        open_file(&mut editor, "unreadable.txt").expect("`#10` 以降は開く");
        assert!(
            !editor.buffer.format.encoding.is_writable(),
            "編集可で開いている"
        );
        // 保存しようとすると止まる。
        let err = write_buffer(&editor, &path, "test").unwrap_err();
        assert!(err.to_string().contains("could not determine"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), UNREADABLE);
    }
    #[test]
    fn ctrl_o_resolves_a_relative_name_against_working_dir() {
        let _guard = env_guard();
        let (_tmp, dir) = scratch("open_relative");
        fs::write(dir.join("note.md"), "hello\n").unwrap();

        let mut editor = EditorState::new(None);
        editor._working_dir = dir.clone();

        open_file(&mut editor, "note.md").expect("working_dir の下に在る");
        assert_eq!(editor.buffer.lines, &["hello".to_string()]);
    }
}

/// 🚨 **不変条件の網** —— *開いたファイルは、編集した分を除いてバイト単位でそのまま返る*
/// （`ROADMAP.md`「The line cozy holds」）。
///
/// ⭐ 測るのは**バイト列**であって、画面でも行数でもない。事故の顔は「開くと空に見える」
/// ではなく「**保存したらファイルが変わっていた**」だった。
///
/// ⚠️ **陽性対照が要る。** 「終端を足さない」だけの実装は下の 4 検体を通してしまうが、
/// `\n` で終わるファイルから終端を**奪う**。∴ 奪われないことを見る検体を同じ表に並べる。
/// 表を 1 本にしているのは、片側だけ足して満足する経路を作らないため。
#[cfg(all(test, unix))]
mod byte_for_byte_round_trip {
    use super::*;
    use crate::state::{EditorState, TextBuffer};
    use std::fs;

    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("cozy_roundtrip_{name}_"))
            .tempdir()
            .unwrap();
        let base = tmp.path().to_path_buf();
        (tmp, base)
    }

    /// ⚠️ `expand_tilde` が `HOME` / `COZY_SANDBOX_ROOT` を読むので、それを差し替える
    /// テストと直列化する（`refusing_unreadable_files` と同じ理由・同じロック）。
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 開いて、**何も編集せず**保存し、ファイルのバイト列を返す。
    fn open_then_save(name: &str, original: &[u8]) -> Vec<u8> {
        let _guard = env_guard();
        let (_tmp, dir) = scratch(name);
        let path = dir.join("subject.txt");
        fs::write(&path, original).unwrap();

        let (lines, format) = match load_startup_document(path.to_str()) {
            StartupDocument::File { lines, format, .. } => (lines, format),
            _ => panic!("検体 {name} は File として開かれなければならない"),
        };
        let mut editor = EditorState::new(None);
        editor.buffer = TextBuffer::from_lines_with_format(lines, format);
        write_buffer(&editor, &path, "test").unwrap();
        fs::read(&path).unwrap()
    }

    #[test]
    fn the_bytes_come_back_unchanged() {
        // (名前, 元のバイト列, なぜこの検体が要るか)
        let cases: &[(&str, &[u8], &str)] = &[
            // ── 直った側（0.2.23 では全部ここが壊れていた）──
            (
                "nonl",
                b"no final newline",
                "終端が無いのに生えていた（16 → 17）",
            ),
            ("one_line_no_nl", b"x", "1 行・終端なし（1 → 2）"),
            ("empty", b"", "0 バイトに改行が生えていた（0 → 1）"),
            (
                "cr_only",
                b"a\rb\rc",
                "CR のみで改行する古い Mac のファイル。cozy は `\\r` を行の区切りとして \
                 読まないので**本文の文字として素通りする** —— 終端さえ足さなければ返る（5 → 6）",
            ),
            // ── 段②で直った側（行末の綴り）──
            (
                "crlf",
                b"a\r\nb\r\n",
                "Windows の綴り。`str::lines()` が `\\r` を剥がしていた（6 → 4）",
            ),
            (
                "mixed",
                b"a\r\nb\nc\r\n",
                "⭐ 行末が**混在**したファイル。全か無かの判定で `Lf` に落ちるので、\
                 残った `\\r` は本文の文字として在った場所に在ったまま返る —— \
                 **寄せない**。多数決で判定するとここが壊れる（GNU nano は 8 → 9）",
            ),
            // ── 陽性対照。「終端を足さない」だけの実装はここで落ちる ──
            ("lf", b"a\nb\n", "陽性対照: 終端を**奪わない**"),
            (
                "bare_newline",
                b"\n",
                "陽性対照: 空行 1 つ（1 B）。⭐ `empty` と `lines` では区別が付かない \
                 （どちらも `[\"\"]`）ので、分けているのは `final_newline` だけ",
            ),
        ];

        // ⚠️ 最初の失敗で止めない —— どれが落ちたかを一覧で見せる。
        let mut broken = Vec::new();
        for (name, original, why) in cases {
            let after = open_then_save(name, original);
            if after != *original {
                broken.push(format!(
                    "  {name}: {} B -> {} B  ({:?} -> {:?})  ← {why}",
                    original.len(),
                    after.len(),
                    String::from_utf8_lossy(original),
                    String::from_utf8_lossy(&after),
                ));
            }
        }
        assert!(
            broken.is_empty(),
            "開いて保存しただけでバイトが変わった検体:\n{}",
            broken.join("\n")
        );
    }

    /// ⭐ **判定が「全か無か」であることを、判定そのものとして固定する。**
    ///
    /// 上の往復表は結果（バイトが返る）を見るが、**なぜ返るか**は見ていない。多数決で
    /// 判定する実装でも `crlf` の検体は通ってしまう（全行 CRLF なので多数決も CRLF）。
    /// 🚨 割れるのは**混在**のときだけなので、そこを名指しで撃つ。
    #[test]
    fn a_single_bare_lf_makes_the_whole_file_lf() {
        use crate::state::LineEnding;
        // 全行 CRLF —— ここだけが CrLf。
        assert_eq!(
            FileFormat::detect_with_encoding_for_test("a\r\nb\r\n").line_ending,
            LineEnding::CrLf
        );
        // `\n` が 1 つでも裸なら、ファイル全体が Lf に落ちる（残りの `\r` は本文）。
        assert_eq!(
            FileFormat::detect_with_encoding_for_test("a\r\nb\nc\r\n").line_ending,
            LineEnding::Lf,
            "多数決だとここが CrLf になり、少数派の行を書き換えることになる"
        );
        // 綴りを名乗る証拠が無いものは既定へ。
        assert_eq!(
            FileFormat::detect_with_encoding_for_test("a\rb\rc").line_ending,
            LineEnding::Lf
        );
        assert_eq!(
            FileFormat::detect_with_encoding_for_test("").line_ending,
            LineEnding::Lf
        );
        assert_eq!(
            FileFormat::detect_with_encoding_for_test("one line").line_ending,
            LineEnding::Lf
        );
    }
}

/// 🚨 **読み取り専用のファイルを、経路によらず拒む。**
///
/// ⚠️ 以前は書けるかどうかが**経路の副作用**だった —— `nlink <= 1` なら
/// tmp→rename（親ディレクトリの権限しか要らない）で `444` を素通しし、
/// ハードリンクが在れば `File::create` が `EACCES` で落ちた。∴ **同じ 444 のファイルが、
/// `ls -l` の 2 列目を見ないと区別できない理由で、書けたり書けなかったりした**。
/// しかも書けた側は `Saved:` と表示した ＝ **画面が事実と違うことを言っていた**。
///
/// ⭐ この網は**値ではなく「2 つが一致すること」**を見る。経路を選ぶ条件（`replaceable`）を
/// 変えても、権限の検査がその手前に在る限り緑のままになる。
#[cfg(all(test, unix))]
mod read_only_files {
    use super::*;
    use crate::state::{EditorState, TextBuffer};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("cozy_ro_test_{name}_"))
            .tempdir()
            .unwrap();
        let base = tmp.path().to_path_buf();
        (tmp, base)
    }

    fn editor_with(lines: &[&str]) -> EditorState {
        let mut editor = EditorState::new(None);
        editor.buffer = TextBuffer::from_lines(lines.iter().map(|s| s.to_string()).collect());
        editor
    }

    /// `mode` のファイルを作り、`linked` なら追加のハードリンクを張る。
    /// 返すのは (書き込み対象のパス, 元の中身)。
    fn subject(dir: &Path, name: &str, mode: u32, linked: bool) -> (PathBuf, String) {
        let path = dir.join(name);
        fs::write(&path, "original\n").unwrap();
        if linked {
            fs::hard_link(&path, dir.join(format!("{name}.hard"))).unwrap();
        }
        // ⚠️ mode はリンクを張った**後**に落とす（読み取り専用のままでは link できる環境と
        // できない環境がある）。
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        (path, "original\n".to_string())
    }

    fn try_save(path: &Path) -> io::Result<()> {
        write_buffer(&editor_with(&["edited"]), path, "test")
    }

    /// 🚨 **本丸** —— 読み取り専用は、ハードリンクの有無によらず**同じ結果**になる。
    #[test]
    fn read_only_is_refused_the_same_way_on_both_paths() {
        let (_tmp, dir) = scratch("refused");
        for (name, linked) in [("single", false), ("linked", true)] {
            let (path, before) = subject(&dir, name, 0o444, linked);
            let err = try_save(&path).expect_err(&format!("{name}: 444 なのに保存できてしまった"));
            assert_eq!(
                err.kind(),
                io::ErrorKind::PermissionDenied,
                "{name}: 拒み方が違う"
            );
            assert!(
                err.to_string().contains("read-only"),
                "{name}: 理由を名乗っていない: {err}"
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                before,
                "{name}: 中身が変わっている"
            );
        }
    }

    /// 🚨 **陽性対照。** これが無いと「常に拒む」実装が緑で通る。
    /// ⭐ ハードリンクの有無を**両方**撃つ —— 経路が 2 本あるのはここでも同じ。
    #[test]
    fn writable_files_still_save_on_both_paths() {
        let (_tmp, dir) = scratch("writable");
        for (name, linked) in [("single", false), ("linked", true)] {
            let (path, _) = subject(&dir, name, 0o644, linked);
            try_save(&path).unwrap_or_else(|e| panic!("{name}: 644 なのに保存できない: {e}"));
            assert_eq!(fs::read_to_string(&path).unwrap(), "edited\n", "{name}");
        }
    }

    /// ⭐ 新規ファイル（まだ無い）は読み取り専用ではない ——
    /// `metadata` が無いので検査を素通りすること。
    #[test]
    fn a_new_file_is_not_read_only() {
        let (_tmp, dir) = scratch("new");
        let path = dir.join("fresh.txt");
        try_save(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "edited\n");
    }

    /// 🚨 **開いた時点の判定** —— これが無いと、`read_only` を常に `false` にしても
    /// フッタの網は緑のまま通る（実際に陰性対照で漏れた）。
    /// ⭐ 保存を止める検査（`write_buffer`）とは**別の事実**なので、別に固定する。
    #[test]
    fn opening_a_read_only_file_reports_it() {
        let _guard = HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_tmp, dir) = scratch("startup");
        let (ro, _) = subject(&dir, "ro.txt", 0o444, false);
        match load_startup_document(ro.to_str()) {
            StartupDocument::File { read_only, .. } => {
                assert!(read_only, "444 のファイルを開いて read_only が false")
            }
            _ => panic!("File として開かれなかった"),
        }
        // 陽性対照 —— 書けるファイルは名乗らない。
        let (rw, _) = subject(&dir, "rw.txt", 0o644, false);
        match load_startup_document(rw.to_str()) {
            StartupDocument::File { read_only, .. } => {
                assert!(!read_only, "644 のファイルが read_only と報告された")
            }
            _ => panic!("File として開かれなかった"),
        }
    }

    /// ⭐ **拒否は OS に訊く。** `PermissionDenied` **以外**の理由で開けないものを
    /// 「読み取り専用」と名乗ると**嘘の理由**になるので、そこは下の経路へ渡す。
    #[test]
    fn only_a_permission_error_counts_as_refused() {
        let (_tmp, dir) = scratch("refused_kind");
        let (ro, _) = subject(&dir, "ro.txt", 0o444, false);
        let meta = fs::metadata(&ro).unwrap();
        assert!(
            write_is_refused(&ro, &meta),
            "444 は（root でない限り）開けないので拒む"
        );

        let (rw, _) = subject(&dir, "rw.txt", 0o644, false);
        let meta = fs::metadata(&rw).unwrap();
        assert!(!write_is_refused(&rw, &meta), "644 は開けるので拒まない");

        // 🚨 **`PermissionDenied` 以外を「読み取り専用」と呼んではいけない。**
        // ⭐ 実在するファイルの `Metadata` を、既に消えたパスに添えて渡す ——
        // `open` は `NotFound` で失敗するが、これは権限の話ではない。
        let meta = fs::metadata(&rw).unwrap();
        assert!(
            !write_is_refused(&dir.join("gone.txt"), &meta),
            "NotFound を read-only と呼んでいる（理由が嘘になる）"
        );

        // ⚠️ 通常ファイル以外は見ない。
        // 🚨 **本当に守りたいのは FIFO** —— `O_WRONLY` で開くと読み手が来るまで止まり、
        // エディタが固まる。⭐ **そこはテストにできない**（門番を外すとこのテスト自身が
        // 固まる）ので、ここではディレクトリで「通常ファイル以外は素通しする」ことだけを
        // 固定する。⚠️ ∴ `is_file()` の門番を外しても**この網は緑のまま**通る。
        let d = fs::metadata(&dir).unwrap();
        assert!(
            !write_is_refused(&dir, &d),
            "ディレクトリをここで判定してはいけない"
        );
    }

    /// ⭐ **開いてみるだけで、中身は動かさない。**
    /// `O_TRUNC` を付けると、検査そのものがファイルを空にする。
    #[test]
    fn probing_does_not_touch_the_contents() {
        let (_tmp, dir) = scratch("probe");
        let (rw, before) = subject(&dir, "rw.txt", 0o644, false);
        let meta = fs::metadata(&rw).unwrap();
        assert!(!write_is_refused(&rw, &meta));
        assert_eq!(
            fs::read_to_string(&rw).unwrap(),
            before,
            "検査がファイルを書き換えている"
        );
    }

    /// ⚠️ **root の挙動はここでは測れない**（テストは非 root で走る）。
    /// 🚨 実装上、root なら `O_WRONLY` の open が通るので**拒まない** ＝ vim と同じで
    /// 「`[read-only]` と名乗るが書ける」。⭐ 名乗りの側（`is_read_only`）は mode を見るので、
    /// **root でも印は出る**。この 2 つが別基準であることをここで固定しておく。
    #[test]
    fn the_badge_and_the_refusal_are_different_questions() {
        let (_tmp, dir) = scratch("two_questions");
        let (ro, _) = subject(&dir, "ro.txt", 0o444, false);
        let meta = fs::metadata(&ro).unwrap();
        // 印は mode を見る ＝ 誰が走らせていても出る。
        assert!(is_read_only(&meta), "444 に印が出ていない");
        // 拒否は OS に訊く ＝ 非 root のここでは拒まれる。
        assert!(write_is_refused(&ro, &meta));

        // ⭐ 印が無くても拒まれることがある（他人所有の 644 など）。逆向きは
        // 非 root では作れないので、ここでは「別の関数である」ことだけを固定する。
        let (rw, _) = subject(&dir, "rw.txt", 0o644, false);
        let meta = fs::metadata(&rw).unwrap();
        assert!(!is_read_only(&meta));
        assert!(!write_is_refused(&rw, &meta));
    }

    /// ⚠️ 見ているのは **write ビットが 1 つも無いこと**。
    /// グループにだけ書ける（`0o464`）ようなファイルは、ここでは拒まない。
    #[test]
    fn only_a_file_with_no_write_bit_at_all_counts() {
        let (_tmp, dir) = scratch("bits");
        let (ro, _) = subject(&dir, "none", 0o444, false);
        assert!(is_read_only(&fs::metadata(&ro).unwrap()));
        let (group, _) = subject(&dir, "group", 0o464, false);
        assert!(!is_read_only(&fs::metadata(&group).unwrap()));
    }
}

/// 🚨 **非 UTF-8 のファイルが、開けて・編集できて・元のバイトで返る**（`#4`）。
///
/// ⭐ 決め方は推測ではなく**往復検査**なので、この網は「開けたものは必ず返る」を
/// 直接測れる。⚠️ そして `#6` の 7 検体（行末・終端）が壊れていないことも見る ——
/// 符号化と行末は**同じ器の別の欄**で、片方を触ると片方が動きやすい。
#[cfg(all(test, unix))]
mod legacy_encodings {
    use super::*;
    use crate::state::{EditorState, TextBuffer};
    use std::fs;

    /// Shift_JIS の「これはSJIS」＋改行。
    const SJIS: &[u8] = &[
        0x82, 0xb1, 0x82, 0xea, 0x82, 0xcd, 0x53, 0x4a, 0x49, 0x53, 0x0a,
    ];
    /// EUC-JP の「これはEUC」＋改行。
    const EUCJP: &[u8] = &[0xa4, 0xb3, 0xa4, 0xec, 0xa4, 0xcf, 0x45, 0x55, 0x43, 0x0a];

    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("cozy_enc_test_{name}_"))
            .tempdir()
            .unwrap();
        let base = tmp.path().to_path_buf();
        (tmp, base)
    }

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 開いて、無編集で保存し、ファイルのバイト列を返す。
    fn open_then_save(name: &str, bytes: &[u8]) -> (Vec<u8>, FileFormat) {
        let _g = guard();
        let (_tmp, dir) = scratch(name);
        let path = dir.join("subject.txt");
        fs::write(&path, bytes).unwrap();
        let (lines, format) = match load_startup_document(path.to_str()) {
            StartupDocument::File { lines, format, .. } => (lines, format),
            _ => panic!("{name}: File として開かれなかった"),
        };
        let mut editor = EditorState::new(None);
        editor.buffer = TextBuffer::from_lines_with_format(lines, format);
        write_buffer(&editor, &path, "test").unwrap();
        (fs::read(&path).unwrap(), format)
    }

    /// 🚨 **本丸** —— 開けて、そのまま返る。
    #[test]
    fn legacy_files_open_and_come_back_unchanged() {
        for (name, bytes, want) in [("sjis", SJIS, "Shift_JIS"), ("eucjp", EUCJP, "EUC-JP")] {
            let (after, format) = open_then_save(name, bytes);
            assert_eq!(after, bytes, "{name}: バイトが変わった");
            assert_eq!(
                format.encoding.label(),
                Some(want),
                "{name}: 何で読んだかを覚えていない"
            );
        }
    }

    /// ⭐ **編集した分は、その符号化のまま書かれる。**
    /// これが無いと「読めているが書けていない」を見逃す。
    #[test]
    fn an_edit_is_written_back_in_the_same_encoding() {
        let _g = guard();
        let (_tmp, dir) = scratch("edit");
        let path = dir.join("subject.txt");
        fs::write(&path, SJIS).unwrap();
        let (lines, format) = match load_startup_document(path.to_str()) {
            StartupDocument::File { lines, format, .. } => (lines, format),
            _ => panic!("File として開かれなかった"),
        };
        let mut editor = EditorState::new(None);
        editor.buffer = TextBuffer::from_lines_with_format(lines, format);
        editor.buffer.lines[0].push('あ');
        write_buffer(&editor, &path, "test").unwrap();

        let after = fs::read(&path).unwrap();
        assert_ne!(after, SJIS, "編集が書かれていない");
        // 書かれたものを Shift_JIS として読み直すと、打った字が入っている。
        let (text, enc) = crate::utils::encoding::decode(&after);
        assert_eq!(enc.label(), Some("Shift_JIS"), "UTF-8 に化けている");
        assert!(text.contains('あ'), "打った字が入っていない: {text:?}");
    }

    /// 🚨 **陽性対照。** `#3` が緩んでいないこと ——
    /// どの候補でも往復しないバイト列は**開かない**。
    #[test]
    fn a_file_in_no_supported_encoding_opens_but_cannot_be_saved() {
        let _g = guard();
        let (_tmp, dir) = scratch("refused");
        let path = dir.join("subject.txt");
        let junk: &[u8] = &[0xff, 0xfe, 0x80, 0x81, 0x0a];
        fs::write(&path, junk).unwrap();
        let format = match load_startup_document(path.to_str()) {
            StartupDocument::File { format, .. } => format,
            _ => panic!("`#10` 以降は開く"),
        };
        assert!(!format.encoding.is_writable(), "編集可で開いている");
        assert_eq!(fs::read(&path).unwrap(), junk, "触っている");
    }
    #[test]
    fn the_shape_work_did_not_regress() {
        for (name, bytes) in [
            ("crlf", &b"a\r\nb\r\n"[..]),
            ("mixed", &b"a\r\nb\nc\r\n"[..]),
            ("cr_only", &b"a\rb\rc"[..]),
            ("nonl", &b"no final newline"[..]),
            ("empty", &b""[..]),
            ("lf", &b"a\nb\n"[..]),
            ("crlf_one", &b"x\r\n"[..]),
        ] {
            let (after, _) = open_then_save(name, bytes);
            assert_eq!(after, bytes, "{name}: `#6` が壊れた");
        }
    }

    // ── パイプ受け入れ (Issue #15) ────────────────────────────────────────────

    /// `czv` の画像分岐が読み切った stdin は、絵でなければスロット経由で文章の道へ戻る
    /// （`#20`）。スロットが効いていれば**本物の stdin には触らない**（このテストは
    /// tty の下でも cargo のハーネスの下でも同じ答えになる —— それが証拠）。
    /// ⚠️ take は 1 回きり: 2 度目の `-` は従来どおり本物の stdin を読む設計。
    #[cfg(feature = "imageview")]
    #[test]
    fn prefetched_stdin_feeds_the_text_path_once() {
        set_prefetched_stdin(b"from the slot\n".to_vec());
        match load_startup_document(Some("-")) {
            StartupDocument::Stdin { lines, .. } => {
                assert_eq!(lines, vec!["from the slot"]);
            }
            _ => panic!("スロットの中身が Stdin として開かれなかった"),
        }
        // 消費済み —— スロットは空に戻っている。
        PREFETCHED_STDIN.with(|slot| assert!(slot.borrow().is_none(), "take が消費していない"));
    }

    #[test]
    fn load_stdin_document_parses_lines_and_format() {
        let input = b"first line\nsecond line\n";
        let doc = load_stdin_document(&input[..]).unwrap();
        match doc {
            StartupDocument::Stdin {
                lines,
                format,
                truncated,
            } => {
                assert_eq!(lines, vec!["first line", "second line"]);
                assert_eq!(format.line_ending, LineEnding::Lf);
                assert!(format.final_newline);
                assert!(!truncated, "64MB 未満なのに truncated が立った");
            }
            _ => panic!("Stdin として開かれなかった"),
        }
    }

    #[test]
    fn load_stdin_document_handles_crlf() {
        let input = b"line 1\r\nline 2\r\n";
        let doc = load_stdin_document(&input[..]).unwrap();
        match doc {
            StartupDocument::Stdin { lines, format, .. } => {
                assert_eq!(lines, vec!["line 1", "line 2"]);
                assert_eq!(format.line_ending, LineEnding::CrLf);
            }
            _ => panic!("Stdin として開かれなかった"),
        }
    }

    #[test]
    fn load_stdin_document_truncates_at_max_pipe_bytes() {
        // MAX_PIPE_BYTES (64MB) + 10 バイトの無限ストリームを模した入力
        use std::io::Read;
        let stream = std::io::repeat(b'x').take((MAX_PIPE_BYTES + 10) as u64);
        let doc = load_stdin_document(stream).unwrap();
        match doc {
            StartupDocument::Stdin { truncated, .. } => {
                assert!(truncated, "上限超過で truncated が立っていない");
            }
            _ => panic!("Stdin として開かれなかった"),
        }
    }
}
