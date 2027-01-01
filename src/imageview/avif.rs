//! AVIF を読む（`#21`・feature `avif`）—— 箱（ISO BMFF）と色の変換はここ、AV1 の復号は `re_rav1d`。
//!
//! `re_rav1d` は `rav1d`（dav1d の Rust 移植・BSD-2-Clause）の写しに、公開前の直しを足した物。
//! `asm` を切って使うので C も nasm も要らない。
//! 🚨 本家の rav1d 1.1.0 に替えない —— 壊れた AV1 を 1 スレッドで読むと `on_error` の中で panic し、
//! 入口が `extern "C"` なので**捕まえられずにプロセスごと落ちる**（端末は raw モードのまま残る）。
//! 本家の main では直っている。1.1 の次が出たら戻せる。スレッドを増やすと、働き手の panic は
//! 落ちる代わりに**待ち続ける**ので、逃げ道にならない。
//! 箱を読む crate（`avif-parse` / `zenavif-parse`）は使わない —— どれも MPL-2.0 で、格子の並びを
//! 読まず、cozy より新しい Rust を求める。静止画に要る箱は少ない。
//!
//! # 読む範囲
//!
//! - 主画像（`pitm`）の 1 枚。8/10/12 ビット・白黒/4:2:0/4:2:2/4:4:4・全域と制限域。出力は 8 ビット。
//! - **格子（タイル）**: 並びは `grid` アイテムの中身どおり。記述が壊れている・枚数が合わない・
//!   タイルの大きさが揃わない物は、並びを推測せずに断る。
//! - 透明（`auxl`）・切り抜き（`clap`）・回転（`irot`）・反転（`imir`）。
//! - ⚠️ ICC・HDR の伝達関数は見ない（PNG / JPEG と同じ扱い）。動画（`avis`）は主画像だけ。
//!
//! # 壊れた物・大きさを偽った物
//!
//! 長さはすべて手元のバイト列と突き合わせ、画素の数は [`MAX_PIXELS`] で切る（格子は確保の前に・
//! 1 枚の絵は `rav1d` がフレームの見出しを読んだ所で）。

use image::{DynamicImage, RgbImage, RgbaImage};
use re_rav1d::include::dav1d::{data::Dav1dData, dav1d::*, headers::*, picture::Dav1dPicture};
use re_rav1d::src::lib::*;
use std::borrow::Cow;
use std::mem::MaybeUninit;
use std::ptr::NonNull;

type Result<T> = std::result::Result<T, String>;

/// 読む画素の上限。`image` の既定（RGBA 512 MiB）と同じ。
const MAX_PIXELS: u32 = 128 << 20;

/// 復号のスレッドの数。📏 2188×1674 で 1 本 68 ms・2 本 77 ms —— 静止画では増やしても速くならない。
const THREADS: i32 = 1;

pub(super) fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let file = Container::parse(bytes)?;
    let item = file.primary;
    let color = file.decode_item(item)?;
    let alpha = file.decode_alpha(item)?;
    if let Some(a) = &alpha
        && (a.width, a.height) != (color.width, color.height)
    {
        return Err("the alpha plane has another size than the image".into());
    }
    let premultiplied = alpha.is_some() && file.refs(b"prem", item).next().is_some();
    let mut image = color.to_image(alpha, premultiplied)?;
    for property in file.properties(item) {
        image = match property.transform(image.width(), image.height())? {
            None => image,
            Some(Transform::Crop(x, y, w, h)) => image.crop_imm(x, y, w, h),
            // 箱の角度は反時計回り、`image` は時計回り。
            Some(Transform::Rotate(1)) => image.rotate270(),
            Some(Transform::Rotate(2)) => image.rotate180(),
            Some(Transform::Rotate(3)) => image.rotate90(),
            Some(Transform::Rotate(_)) => image,
            Some(Transform::FlipVertical) => image.flipv(),
            Some(Transform::FlipHorizontal) => image.fliph(),
        };
    }
    Ok(image)
}

// ---- 箱 ----

/// 前から読む。足りなければエラー（panic しない）。
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or("a box is cut short")?;
        self.0 = rest;
        Ok(head)
    }

    /// `n`（0〜8）バイトの大きい端が先の数。0 バイトは 0。
    fn uint(&mut self, n: usize) -> Result<u64> {
        Ok(self
            .take(n)?
            .iter()
            .fold(0, |v, &b| (v << 8) | u64::from(b)))
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(self.uint(2)? as u16)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(self.uint(4)? as u32)
    }

    fn fourcc(&mut self) -> Result<[u8; 4]> {
        Ok(self.take(4)?.try_into().expect("4 bytes"))
    }

    /// 版と旗（FullBox の先頭）。
    fn version_flags(&mut self) -> Result<(u8, u32)> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0xff_ffff))
    }

    /// アイテムの番号（版によって 2 か 4 バイト）。
    fn item_id(&mut self, wide: bool) -> Result<u32> {
        Ok(self.uint(if wide { 4 } else { 2 })? as u32)
    }

    /// 次の箱の種類と中身。終わりなら `None`。
    fn next_box(&mut self) -> Result<Option<([u8; 4], Reader<'a>)>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let size = self.u32()?;
        let kind = self.fourcc()?;
        let body = match size {
            0 => self.0.len(),
            1 => (self.uint(8)?.checked_sub(16))
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("a box has an impossible size")?,
            n => (n as usize)
                .checked_sub(8)
                .ok_or("a box has an impossible size")?,
        };
        Ok(Some((kind, Reader(self.take(body)?))))
    }
}

/// アイテムの中身の在りか。
struct Location {
    item: u32,
    /// 0 = ファイルの先頭から、1 = `idat` の中。
    method: u16,
    /// （始まり, 長さ）。長さ 0 は「終わりまで」。
    extents: Vec<(u64, u64)>,
}

fn check_size(width: u32, height: u32) -> Result<()> {
    if u64::from(width) * u64::from(height) > u64::from(MAX_PIXELS) {
        return Err(format!("too large ({width}x{height})"));
    }
    Ok(())
}

struct Reference {
    kind: [u8; 4],
    from: u32,
    to: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Property<'a> {
    kind: [u8; 4],
    body: Reader<'a>,
}

enum Transform {
    /// x, y, 幅, 高さ。
    Crop(u32, u32, u32, u32),
    /// 反時計回りに 90 度 × n。
    Rotate(u8),
    FlipVertical,
    FlipHorizontal,
}

impl Property<'_> {
    /// 幅 `width`・高さ `height` の絵に、することが在れば。
    fn transform(&self, width: u32, height: u32) -> Result<Option<Transform>> {
        let mut r = self.body;
        Ok(Some(match &self.kind {
            b"irot" => Transform::Rotate(r.u8()? & 3),
            // 0 = 上下、1 = 左右を入れ替える。
            b"imir" if r.u8()? & 1 == 0 => Transform::FlipVertical,
            b"imir" => Transform::FlipHorizontal,
            // 画素の境目に合わない・絵からはみ出す切り抜きは、しない（切らない絵を出す）。
            b"clap" => {
                let mut n = [0; 8];
                for n in &mut n {
                    *n = r.u32()?;
                }
                let x = aperture(width, [n[0], n[1], n[4], n[5]]);
                let y = aperture(height, [n[2], n[3], n[6], n[7]]);
                match (x, y) {
                    (Some((x, w)), Some((y, h))) => Transform::Crop(x, y, w, h),
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        }))
    }
}

/// `clap` の 1 辺（長さの分子・分母、真ん中からのずれの分子・分母）を（始まり, 長さ）に。
fn aperture(all: u32, [n, d, offset, offset_d]: [u32; 4]) -> Option<(u32, u32)> {
    let length = n.checked_div(d).filter(|l| *l > 0 && n % d == 0)?;
    let (all, offset_d) = (i64::from(all), i64::from(offset_d));
    // ずれだけは符号が付く。始まり = (全体 − 長さ) / 2 + ずれ。
    let twice = (all - i64::from(length)) * offset_d + 2 * i64::from(offset as i32);
    let start = twice
        .checked_div(2 * offset_d)
        .filter(|s| s * 2 * offset_d == twice)?;
    let inside = start >= 0 && start + i64::from(length) <= all;
    inside.then_some((start as u32, length))
}

/// `meta` の箱から、絵を読むのに要る分。
struct Container<'a> {
    bytes: &'a [u8],
    idat: &'a [u8],
    primary: u32,
    kinds: Vec<(u32, [u8; 4])>,
    locations: Vec<Location>,
    references: Vec<Reference>,
    /// `ipco` の並び（`ipma` は 1 から数える）。
    shared: Vec<Property<'a>>,
    /// アイテムごとの（性質の番号, 欠かせないか）。
    associations: Vec<(u32, Vec<(usize, bool)>)>,
}

impl<'a> Container<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut top = Reader(bytes);
        let mut meta = loop {
            match top.next_box()? {
                Some((kind, body)) if &kind == b"meta" => break body,
                Some(_) => {}
                None => return Err("no still image in the file".into()),
            }
        };
        meta.version_flags()?;
        let mut primary = None;
        let mut file = Container {
            bytes,
            idat: &[],
            primary: 0,
            kinds: Vec::new(),
            locations: Vec::new(),
            references: Vec::new(),
            shared: Vec::new(),
            associations: Vec::new(),
        };
        while let Some((kind, mut r)) = meta.next_box()? {
            match &kind {
                b"pitm" => {
                    let (version, _) = r.version_flags()?;
                    primary = Some(r.item_id(version > 0)?);
                }
                b"iinf" => file.read_kinds(r)?,
                b"iloc" => file.read_locations(r)?,
                b"iref" => file.read_references(r)?,
                b"iprp" => file.read_properties(r)?,
                b"idat" => file.idat = r.0,
                _ => {}
            }
        }
        file.primary = primary.ok_or("no primary image")?;
        Ok(file)
    }

    fn read_kinds(&mut self, mut r: Reader) -> Result<()> {
        let (version, _) = r.version_flags()?;
        r.uint(if version == 0 { 2 } else { 4 })?; // 数。箱の終わりまで読むので使わない
        while let Some((kind, mut r)) = r.next_box()? {
            let (version, _) = r.version_flags()?;
            if &kind != b"infe" || version < 2 {
                continue;
            }
            let id = r.item_id(version > 2)?;
            r.u16()?; // protection
            self.kinds.push((id, r.fourcc()?));
        }
        Ok(())
    }

    fn read_locations(&mut self, mut r: Reader) -> Result<()> {
        let (version, _) = r.version_flags()?;
        if version > 2 {
            return Err(format!("unknown version {version} of the item locations"));
        }
        let sizes = r.u16()?;
        let [offset, length, base, index] = [12, 8, 4, 0].map(|s| usize::from(sizes >> s & 15));
        let index = if version == 0 { 0 } else { index };
        if [offset, length, base, index].iter().any(|n| *n > 8) {
            return Err("impossible item locations".into());
        }
        for _ in 0..r.item_id(version == 2)? {
            let item = r.item_id(version == 2)?;
            let method = if version == 0 { 0 } else { r.u16()? & 15 };
            let elsewhere = r.u16()? != 0;
            let base = r.uint(base)?;
            let mut extents = Vec::new();
            for _ in 0..r.u16()? {
                r.uint(index)?;
                let start = r.uint(offset)?.checked_add(base);
                extents.push((start.ok_or("impossible item locations")?, r.uint(length)?));
                // 中身の無い欄（0 バイトずつ）だけで回り続けない。
                if offset + length == 0 {
                    break;
                }
            }
            self.locations.push(Location {
                item,
                method: if elsewhere { u16::MAX } else { method },
                extents,
            });
        }
        Ok(())
    }

    fn read_references(&mut self, mut r: Reader) -> Result<()> {
        let (version, _) = r.version_flags()?;
        while let Some((kind, mut r)) = r.next_box()? {
            let from = r.item_id(version > 0)?;
            let to = (0..r.u16()?)
                .map(|_| r.item_id(version > 0))
                .collect::<Result<_>>()?;
            self.references.push(Reference { kind, from, to });
        }
        Ok(())
    }

    fn read_properties(&mut self, mut r: Reader<'a>) -> Result<()> {
        while let Some((kind, mut r)) = r.next_box()? {
            match &kind {
                b"ipco" => {
                    while let Some((kind, body)) = r.next_box()? {
                        self.shared.push(Property { kind, body });
                    }
                }
                b"ipma" => {
                    let (version, flags) = r.version_flags()?;
                    for _ in 0..r.u32()? {
                        let item = r.item_id(version > 0)?;
                        let list = (0..r.u8()?)
                            .map(|_| {
                                let (v, essential) = if flags & 1 == 0 {
                                    (u16::from(r.u8()?), 1 << 7)
                                } else {
                                    (r.u16()?, 1 << 15)
                                };
                                Ok((usize::from(v & (essential - 1)), v & essential != 0))
                            })
                            .collect::<Result<_>>()?;
                        self.associations.push((item, list));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn kind(&self, item: u32) -> Option<&[u8; 4]> {
        self.kinds.iter().find(|k| k.0 == item).map(|k| &k.1)
    }

    /// `item` から `kind` で指している先。
    fn refs(&self, kind: &[u8; 4], item: u32) -> impl Iterator<Item = u32> {
        self.references
            .iter()
            .filter(move |r| &r.kind == kind && r.from == item)
            .flat_map(|r| r.to.iter().copied())
    }

    /// `item` の性質を、書かれた順に（回転と反転は順が意味を持つ）。
    fn associated(&self, item: u32) -> impl Iterator<Item = (Property<'a>, bool)> {
        self.associations
            .iter()
            .filter(move |a| a.0 == item)
            .flat_map(|a| &a.1)
            .filter_map(|&(i, essential)| Some((*self.shared.get(i.checked_sub(1)?)?, essential)))
    }

    fn properties(&self, item: u32) -> impl Iterator<Item = Property<'a>> {
        self.associated(item).map(|p| p.0)
    }

    fn property(&self, kind: &[u8; 4], item: u32) -> Option<Reader<'a>> {
        self.properties(item)
            .find(|p| &p.kind == kind)
            .map(|p| p.body)
    }

    fn data(&self, item: u32) -> Result<Cow<'a, [u8]>> {
        let place = self
            .locations
            .iter()
            .find(|l| l.item == item)
            .ok_or("an item has no data")?;
        let source = match place.method {
            0 => self.bytes,
            1 => self.idat,
            _ => return Err("the data of an item is somewhere else".into()),
        };
        let mut data: Cow<[u8]> = Cow::Borrowed(&[]);
        for &(start, length) in &place.extents {
            let part = usize::try_from(start)
                .ok()
                .and_then(|s| source.get(s..))
                .and_then(|rest| match length {
                    0 => Some(rest),
                    n => rest.get(..usize::try_from(n).ok()?),
                })
                .ok_or("the data of an item is cut short")?;
            if data.is_empty() {
                data = Cow::Borrowed(part);
            // 同じ所を何度も指して膨らませない。
            } else if data.len() + part.len() > source.len() {
                return Err("the data of an item overlaps".into());
            } else {
                data.to_mut().extend_from_slice(part);
            }
        }
        Ok(data)
    }

    /// 透明の絵。格子では、格子そのものに付く形と、タイルの 1 枚ずつに付く形が在る。
    fn decode_alpha(&self, item: u32) -> Result<Option<Planes>> {
        let alpha_of = |item: u32| {
            self.references
                .iter()
                .filter(|r| &r.kind == b"auxl" && r.to.contains(&item))
                .map(|r| r.from)
                .find(|&a| {
                    self.property(b"auxC", a).is_some_and(|mut r| {
                        let name = r.take(4).ok().and(r.0.split(|b| *b == 0).next());
                        name == Some(b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha")
                            || name == Some(b"urn:mpeg:hevc:2015:auxid:1")
                    })
                })
        };
        if let Some(alpha) = alpha_of(item) {
            return self.decode_item(alpha).map(Some);
        }
        if self.kind(item) != Some(b"grid") {
            return Ok(None);
        }
        let tiles: Vec<Option<u32>> = self.refs(b"dimg", item).map(alpha_of).collect();
        if tiles.iter().all(Option::is_none) {
            return Ok(None);
        }
        let tiles: Option<Vec<u32>> = tiles.into_iter().collect();
        let tiles = tiles.ok_or("only some tiles have an alpha plane")?;
        self.decode_grid(item, &tiles).map(Some)
    }

    /// 1 つのアイテム（1 枚の絵か格子）を、色を変えずに読む。
    fn decode_item(&self, item: u32) -> Result<Planes> {
        let mut planes = match self.kind(item) {
            Some(b"av01") => self.decode_av1(item, |pic| {
                Planes::for_picture(pic, pic.p.w as u32, pic.p.h as u32)?.filled(pic)
            })?,
            Some(b"grid") => {
                self.check_essential(item)?;
                let tiles: Vec<u32> = self.refs(b"dimg", item).collect();
                self.decode_grid(item, &tiles)?
            }
            Some(other) => {
                return Err(format!(
                    "an item of an unknown kind ({})",
                    other.escape_ascii()
                ));
            }
            None => return Err("an item is missing".into()),
        };
        // 箱の色の記述（nclx）は、AV1 の中の物より優先する。
        for property in self.properties(item).filter(|p| &p.kind == b"colr") {
            let mut r = property.body;
            if &r.fourcc()? == b"nclx" {
                planes.primaries = u32::from(r.u16()?);
                r.u16()?; // 伝達関数
                planes.matrix = u32::from(r.u16()?);
                planes.full_range = r.u8()? & 0x80 != 0;
            }
        }
        Ok(planes)
    }

    /// 知らない性質が「欠かせない」と言われていたら、化けた絵を出さずに断る。
    fn check_essential(&self, item: u32) -> Result<()> {
        for (property, _) in self.associated(item).filter(|p| p.1) {
            let known = match &property.kind {
                b"av1C" | b"ispe" | b"pixi" | b"colr" | b"pasp" | b"auxC" | b"irot" | b"imir"
                | b"clap" | b"a1op" | b"a1lx" | b"clli" | b"mdcv" => true,
                // どの層でもよい（0xffff）なら、いつもの「いちばん良い層」。
                b"lsel" => property.body.0 == [0xff, 0xff],
                _ => false,
            };
            if !known {
                return Err(format!(
                    "the image needs a feature that is not supported ({})",
                    property.kind.escape_ascii()
                ));
            }
        }
        Ok(())
    }

    fn decode_av1<T>(&self, item: u32, read: impl FnOnce(&Dav1dPicture) -> Result<T>) -> Result<T> {
        self.check_essential(item)?;
        // 大きすぎる物は、復号器に渡す前に理由を言う（嘘の大きさなら `rav1d` の上限が受ける）。
        if let Some(mut r) = self.property(b"ispe", item) {
            r.version_flags()?;
            check_size(r.u32()?, r.u32()?)?;
        }
        let layer = match self.property(b"a1op", item) {
            Some(mut r) => r.u8()?,
            None => 0,
        };
        read(&decode_av1(&self.data(item)?, layer)?.0)
    }

    /// `tiles` を、格子 `item` の記述どおりに並べる。
    fn decode_grid(&self, item: u32, tiles: &[u32]) -> Result<Planes> {
        let data = self.data(item)?;
        let mut r = Reader(&data);
        let version = r.u8()?;
        let size = if r.u8()? & 1 == 0 { 2 } else { 4 };
        let rows = usize::from(r.u8()?) + 1;
        let columns = usize::from(r.u8()?) + 1;
        let (width, height) = (r.uint(size)? as u32, r.uint(size)? as u32);
        if version != 0 || width == 0 || height == 0 {
            return Err("the layout of the tiles cannot be read".into());
        }
        check_size(width, height)?;
        if tiles.len() != rows * columns {
            return Err(format!(
                "{} tiles for a layout of {columns}x{rows}",
                tiles.len()
            ));
        }
        let mut canvas: Option<(Planes, u32, u32)> = None;
        for (i, &tile) in tiles.iter().enumerate() {
            if self.kind(tile) != Some(b"av01") {
                return Err("a tile is no AV1 image".into());
            }
            self.decode_av1(tile, |pic| {
                let (w, h) = (pic.p.w as u32, pic.p.h as u32);
                let (planes, tile_w, tile_h) = match &mut canvas {
                    Some(c) => c,
                    None => {
                        let fits = |tile: u32, count: usize, all: u32| {
                            let (tile, count) = (u64::from(tile), count as u64);
                            // 余りは端の 1 枚の中だけ。
                            tile * count >= u64::from(all) && tile * (count - 1) < u64::from(all)
                        };
                        if !fits(w, columns, width) || !fits(h, rows, height) {
                            return Err(format!(
                                "{columns}x{rows} tiles of {w}x{h} for an image of {width}x{height}"
                            ));
                        }
                        canvas.insert((Planes::for_picture(pic, width, height)?, w, h))
                    }
                };
                if (w, h) != (*tile_w, *tile_h) || !planes.same_format(pic) {
                    return Err("the tiles are not alike".into());
                }
                planes.put(pic, (i % columns) as u32 * w, (i / columns) as u32 * h)
            })?;
        }
        Ok(canvas.ok_or("a layout without tiles")?.0)
    }
}

// ---- AV1 ----

struct Decoder(Option<Dav1dContext>);

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: `dav1d_open` が書いた物で、閉じるのはここだけ。
        unsafe { dav1d_close(Some(NonNull::from(&mut self.0))) };
    }
}

struct Data(Dav1dData);

impl Drop for Data {
    fn drop(&mut self) {
        // SAFETY: `dav1d_data_create` が書いた物。使い切った後は空で、空は何もしない。
        unsafe { dav1d_data_unref(Some(NonNull::from(&mut self.0))) };
    }
}

struct Picture(Dav1dPicture);

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: `dav1d_get_picture` が書いた物（失敗のときは空）。
        unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) };
    }
}

/// AV1 の 1 枚を復号する。層に分かれた物は、いちばん良い層。
fn decode_av1(bytes: &[u8], operating_point: u8) -> Result<Picture> {
    if bytes.is_empty() {
        return Err("an item has no data".into());
    }
    let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
    // SAFETY: 書く先は `settings`。この呼び出しが全部の欄を埋める。
    let mut settings = unsafe {
        dav1d_default_settings(NonNull::from(&mut settings).cast());
        settings.assume_init()
    };
    settings.n_threads = THREADS;
    settings.max_frame_delay = 1;
    settings.all_layers = 0;
    settings.operating_point = operating_point.into();
    settings.frame_size_limit = MAX_PIXELS;
    // 既定では標準エラーに書く —— 絵を出している画面を汚す。
    // SAFETY: 呼ぶ先が無い。
    settings.logger = unsafe { Dav1dLogger::new(None, None) };

    let mut decoder = Decoder(None);
    // SAFETY: どちらも生きている自前の変数。
    let opened = unsafe {
        dav1d_open(
            Some(NonNull::from(&mut decoder.0)),
            Some(NonNull::from(&mut settings)),
        )
    };
    if opened.0 != 0 {
        return Err("the decoder does not start".into());
    }
    let mut data = Data(Dav1dData::default());
    // SAFETY: 返るのは `bytes.len()` バイトの新しい領域か null。
    unsafe {
        let to = dav1d_data_create(Some(NonNull::from(&mut data.0)), bytes.len());
        if to.is_null() {
            return Err("out of memory".into());
        }
        to.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
    }
    let mut last = None;
    loop {
        let left = data.0.sz;
        if left > 0 {
            // SAFETY: 開いている復号器と、上で作ったデータ。
            unsafe { dav1d_send_data(decoder.0, Some(NonNull::from(&mut data.0))) };
        }
        let mut picture = Picture(Dav1dPicture::default());
        // SAFETY: 開いている復号器と、空の絵。
        let got =
            unsafe { dav1d_get_picture(decoder.0, Some(NonNull::from(&mut picture.0))) }.0 == 0;
        if got && picture.0.data[0].is_some() {
            last = Some(picture);
        } else if data.0.sz == left {
            // 送る物も出てくる物も、もう無い。
            break;
        }
    }
    last.filter(|_| data.0.sz == 0)
        .ok_or_else(|| "broken AV1 data".into())
}

// ---- 画素 ----

/// 復号したままの 3 枚の面（隙間なし）。格子はここに並べてから色を変える —— 先に変えると、
/// 間引かれた色を補うときに隣のタイルが見えず、継ぎ目が出る。
struct Planes {
    width: u32,
    height: u32,
    bits: i32,
    /// 色の面の間引き（横, 縦）を 2 の何乗で。
    shift: (u32, u32),
    /// Y・U・V。白黒は Y だけ（ほかは空）。
    samples: [Vec<u16>; 3],
    primaries: u32,
    matrix: u32,
    full_range: bool,
}

/// 面の間引きと、色の面が在るか。
fn layout(pic: &Dav1dPicture) -> ((u32, u32), bool) {
    match pic.p.layout {
        DAV1D_PIXEL_LAYOUT_I400 => ((0, 0), false),
        DAV1D_PIXEL_LAYOUT_I420 => ((1, 1), true),
        DAV1D_PIXEL_LAYOUT_I422 => ((1, 0), true),
        _ => ((0, 0), true),
    }
}

impl Planes {
    /// `pic` と同じ形式の、まだ中身の無い面。
    fn for_picture(pic: &Dav1dPicture, width: u32, height: u32) -> Result<Self> {
        let (shift, color) = layout(pic);
        // SAFETY: 絵が生きている間、見出しも生きている。
        let header = unsafe { pic.seq_hdr.ok_or("an image without a header")?.as_ref() };
        let plane = |w: u32, h: u32| -> Result<Vec<u16>> {
            let size = w as usize * h as usize;
            let mut samples = Vec::new();
            samples.try_reserve_exact(size).map_err(|e| e.to_string())?;
            samples.resize(size, 0);
            Ok(samples)
        };
        let chroma = || match color {
            true => plane(half(width, shift.0), half(height, shift.1)),
            false => Ok(Vec::new()),
        };
        Ok(Planes {
            width,
            height,
            bits: pic.p.bpc,
            shift,
            samples: [plane(width, height)?, chroma()?, chroma()?],
            primaries: header.pri,
            matrix: header.mtrx,
            full_range: header.color_range != 0,
        })
    }

    fn same_format(&self, pic: &Dav1dPicture) -> bool {
        let color = !self.samples[1].is_empty();
        self.bits == pic.p.bpc && (self.shift, color) == layout(pic)
    }

    fn filled(mut self, pic: &Dav1dPicture) -> Result<Self> {
        self.put(pic, 0, 0)?;
        Ok(self)
    }

    /// `pic` を左上 (x, y) に写す。はみ出す分は捨てる。
    fn put(&mut self, pic: &Dav1dPicture, x: u32, y: u32) -> Result<()> {
        for (i, samples) in self.samples.iter_mut().enumerate() {
            if samples.is_empty() {
                continue;
            }
            let (sx, sy) = if i == 0 { (0, 0) } else { self.shift };
            if x & ((1 << sx) - 1) != 0 || y & ((1 << sy) - 1) != 0 {
                return Err("a tile begins between two samples".into());
            }
            let (x, y) = ((x >> sx) as usize, (y >> sy) as usize);
            let width = half(self.width, sx) as usize;
            let height = half(self.height, sy) as usize;
            let columns = (half(pic.p.w as u32, sx) as usize).min(width.saturating_sub(x));
            let rows = (half(pic.p.h as u32, sy) as usize).min(height.saturating_sub(y));
            let from = pic.data[i].ok_or("an image without a plane")?;
            let stride = pic.stride[usize::from(i > 0)];
            for row in 0..rows {
                let to = &mut samples[(y + row) * width + x..][..columns];
                // SAFETY: 面は `stride` バイトおきに `rows` 行以上あり、1 行に `columns` 個以上ある。
                // 8 ビットは u8、ほかは u16 で入っている。
                unsafe {
                    let line = from.as_ptr().byte_offset(row as isize * stride);
                    if pic.p.bpc == 8 {
                        let line = std::slice::from_raw_parts(line.cast::<u8>(), columns);
                        for (to, from) in to.iter_mut().zip(line) {
                            *to = u16::from(*from);
                        }
                    } else {
                        to.copy_from_slice(std::slice::from_raw_parts(line.cast::<u16>(), columns));
                    }
                }
            }
        }
        Ok(())
    }

    /// 明るさを 0〜255 にする（引く数, 掛ける数）。
    fn luma_scale(&self) -> (f32, f32) {
        let unit = (1 << (self.bits - 8)) as f32;
        if self.full_range {
            (0.0, 255.0 / ((1 << self.bits) - 1) as f32)
        } else {
            (16.0 * unit, 255.0 / (219.0 * unit))
        }
    }

    fn to_image(&self, alpha: Option<Planes>, premultiplied: bool) -> Result<DynamicImage> {
        let too_large = "the image does not fit into memory";
        let (w, h) = (self.width, self.height);
        let channels = if alpha.is_some() { 4 } else { 3 };
        let size = w as usize * h as usize * channels;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(size).map_err(|_| too_large)?;
        pixels.resize(size, 0u8);
        self.to_rgb(&mut pixels, channels)?;
        let Some(alpha) = alpha else {
            let image = RgbImage::from_raw(w, h, pixels).ok_or(too_large)?;
            return Ok(DynamicImage::ImageRgb8(image));
        };
        let (offset, scale) = alpha.luma_scale();
        let (pixel, _) = pixels.as_chunks_mut::<4>();
        for (pixel, a) in pixel.iter_mut().zip(&alpha.samples[0]) {
            pixel[3] = to_byte((f32::from(*a) - offset) * scale);
            if premultiplied && pixel[3] != 0 {
                let a = u32::from(pixel[3]);
                for c in &mut pixel[..3] {
                    *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        let image = RgbaImage::from_raw(w, h, pixels).ok_or(too_large)?;
        Ok(DynamicImage::ImageRgba8(image))
    }

    /// `out` の 1 画素は `channels` バイトで、初めの 3 つに書く。
    fn to_rgb(&self, out: &mut [u8], channels: usize) -> Result<()> {
        let width = self.width as usize;
        let (offset, scale) = self.luma_scale();
        let lines = self.samples[0].chunks_exact(width);
        let out = out.chunks_exact_mut(width * channels);
        let [_, u_plane, v_plane] = &self.samples;
        if u_plane.is_empty() {
            for (line, out) in lines.zip(out) {
                for (y, pixel) in line.iter().zip(out.chunks_exact_mut(channels)) {
                    pixel[..3].fill(to_byte((f32::from(*y) - offset) * scale));
                }
            }
            return Ok(());
        }
        let colors = Colors::new(self.matrix, self.primaries)?;
        let (middle, color_scale) = match &colors {
            // G・B・R がそのまま入っている（明るさと同じ目盛り）。
            Colors::Gbr if self.shift == (0, 0) => (offset, scale),
            Colors::Gbr => return Err("RGB with reduced colors".into()),
            _ => {
                let unit = (1 << (self.bits - 8)) as f32;
                let scale = if self.full_range {
                    scale
                } else {
                    255.0 / (224.0 * unit)
                };
                (128.0 * unit, scale)
            }
        };
        let columns = half(self.width, self.shift.0) as usize;
        let mut near_far = vec![0.0; columns];
        let (mut u, mut v) = (vec![0.0; width], vec![0.0; width]);
        for (row, (line, out)) in lines.zip(out).enumerate() {
            for (plane, to) in [(u_plane, &mut u), (v_plane, &mut v)] {
                self.chroma_line(plane, row, &mut near_far, to);
                for c in to.iter_mut() {
                    *c = (*c - middle) * color_scale;
                }
            }
            let pixels = out.chunks_exact_mut(channels);
            for (((y, u), v), pixel) in line.iter().zip(&u).zip(&v).zip(pixels) {
                let y = (f32::from(*y) - offset) * scale;
                let rgb = match colors {
                    Colors::Gbr => [*v, y, *u],
                    Colors::Matrix { rv, gu, gv, bu } => {
                        [y + rv * v, y + gu * u + gv * v, y + bu * u]
                    }
                    Colors::YCgCo => [y - u + v, y + u, y - u - v],
                };
                for (to, c) in pixel.iter_mut().zip(rgb) {
                    *to = to_byte(c);
                }
            }
        }
        Ok(())
    }

    /// `row` 行目の色を、間引かれた面から画素の数まで補う（近いほうに 3/4・遠いほうに 1/4）。
    fn chroma_line(&self, plane: &[u16], row: usize, blended: &mut [f32], to: &mut [f32]) {
        let columns = blended.len();
        let line = |row: usize| &plane[row * columns..][..columns];
        if self.shift.1 == 0 {
            for (b, n) in blended.iter_mut().zip(line(row)) {
                *b = f32::from(*n);
            }
        } else {
            let rows = plane.len() / columns;
            let near = row / 2;
            let far = if row.is_multiple_of(2) {
                near.saturating_sub(1)
            } else {
                (near + 1).min(rows - 1)
            };
            for ((b, n), f) in blended.iter_mut().zip(line(near)).zip(line(far)) {
                *b = f32::from(*n) * 0.75 + f32::from(*f) * 0.25;
            }
        }
        if self.shift.0 == 0 {
            to.copy_from_slice(blended);
            return;
        }
        for (i, to) in to.chunks_mut(2).enumerate() {
            let near = blended[i] * 0.75;
            to[0] = near + blended[i.saturating_sub(1)] * 0.25;
            if let Some(right) = to.get_mut(1) {
                *right = near + blended[(i + 1).min(columns - 1)] * 0.25;
            }
        }
    }
}

/// 間引いた後の長さ（端数は切り上げ）。
fn half(n: u32, shift: u32) -> u32 {
    (n + (1 << shift) - 1) >> shift
}

fn to_byte(v: f32) -> u8 {
    (v + 0.5) as u8 // 範囲の外は端に寄る
}

/// Y・U・V から R・G・B へ（H.273 の MatrixCoefficients）。
enum Colors {
    Gbr,
    YCgCo,
    Matrix { rv: f32, gu: f32, gv: f32, bu: f32 },
}

impl Colors {
    fn new(matrix: u32, primaries: u32) -> Result<Self> {
        let (kr, kb) = match (matrix, primaries) {
            (0, _) => return Ok(Colors::Gbr),
            (8, _) => return Ok(Colors::YCgCo),
            (1, _) | (12, 1) => (0.2126, 0.0722),
            (4, _) => (0.30, 0.11),
            (7, _) => (0.212, 0.087),
            (9, _) | (12, 9) => (0.2627, 0.0593),
            (12, 12) => (0.22897, 0.07929), // Display P3 の原色から出した物
            // 2 は「書いていない」—— AVIF の決まりで BT.601。
            (2 | 5 | 6, _) => (0.299, 0.114),
            _ => return Err(format!("unknown color matrix {matrix}")),
        };
        let kg = 1.0 - kr - kb;
        let (rv, bu) = (2.0 * (1.0 - kr), 2.0 * (1.0 - kb));
        Ok(Colors::Matrix {
            rv,
            gu: -bu * kb / kg,
            gv: -rv * kr / kg,
            bu,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    macro_rules! sample {
        ($name:literal) => {
            include_bytes!(concat!("testdata/", $name, ".avif"))
        };
    }

    // 見本 `quad-*` は 4 つの色に分けた 48×32（`avifenc` で作った物）。
    const RED: [u8; 3] = [220, 30, 30];
    const GREEN: [u8; 3] = [30, 200, 40];
    const BLUE: [u8; 3] = [40, 50, 210];
    const WHITE: [u8; 3] = [240; 3];

    /// 左上・右上・左下・右下の、真ん中あたりの画素。
    fn corners(image: &DynamicImage) -> [[u8; 4]; 4] {
        let (w, h) = image.dimensions();
        [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| image.get_pixel(w * x / 4, h * y / 4).0)
    }

    #[track_caller]
    fn assert_corners(image: &DynamicImage, want: [[u8; 3]; 4]) {
        let got = corners(image);
        for (got, want) in got.iter().zip(want) {
            let near = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 4);
            assert!(near, "{got:?} ではなく {want:?} のはず");
        }
    }

    #[test]
    fn depths_ranges_and_reduced_colors_read_alike() {
        for bytes in [
            &sample!("quad-8-420-limited")[..],
            sample!("quad-10-444"),
            sample!("quad-12-422-limited"),
            sample!("quad-rgb"),
        ] {
            let image = decode(bytes).unwrap();
            assert_eq!(image.dimensions(), (48, 32));
            assert!(!image.color().has_alpha());
            assert_corners(&image, [RED, GREEN, BLUE, WHITE]);
        }
        let gray = decode(sample!("quad-10-gray-limited")).unwrap();
        // 明るさは BT.601 の重み。
        assert_corners(&gray, [[87; 3], [131; 3], [65; 3], [240; 3]]);
    }

    /// 透けている絵は、透けた PNG と同じ形（色はそのまま＋透明）で返る。
    #[test]
    fn transparency_is_kept() {
        for bytes in [&sample!("quad-alpha")[..], sample!("quad-premultiplied")] {
            let image = decode(bytes).unwrap();
            assert!(image.color().has_alpha());
            let [red, green, blue, white] = corners(&image);
            assert_eq!([red[3], green[3], white[3]], [0, 255, 255]);
            assert!(blue[3].abs_diff(128) <= 2, "{blue:?}");
            // 透明を掛けて書かれた色（premultiplied）も、割って元の濃さに戻る。
            assert!(blue[2].abs_diff(BLUE[2]) <= 6, "{blue:?}");
            assert!(green[1].abs_diff(GREEN[1]) <= 4, "{green:?}");
        }
    }

    #[test]
    fn rotation_mirror_and_crop_are_applied() {
        // 反時計回りに 90 度: 右上が左上に来る。
        let turned = decode(sample!("quad-irot1")).unwrap();
        assert_eq!(turned.dimensions(), (32, 48));
        assert_corners(&turned, [GREEN, WHITE, RED, BLUE]);
        // 回してから、上下を入れ替える。
        let both = decode(sample!("quad-irot1-imir0")).unwrap();
        assert_corners(&both, [RED, BLUE, GREEN, WHITE]);
        let mirrored = decode(sample!("quad-imir1")).unwrap();
        assert_corners(&mirrored, [GREEN, RED, WHITE, BLUE]);
        // 右の半分だけ（真ん中から右へ 12 ずらした、幅 24）。
        let cropped = decode(sample!("quad-clap")).unwrap();
        assert_eq!(cropped.dimensions(), (24, 32));
        assert_corners(&cropped, [GREEN, GREEN, WHITE, WHITE]);
    }

    #[test]
    fn an_impossible_crop_is_none() {
        assert_eq!(aperture(48, [24, 1, 12, 1]), Some((24, 24)));
        assert_eq!(aperture(48, [24, 1, -12_i32 as u32, 1]), Some((0, 24)));
        // 半端な画素・はみ出し・0。
        for n in [[23, 1, 0, 1], [24, 1, 13, 1], [0, 1, 0, 1], [1, 0, 0, 1]] {
            assert_eq!(aperture(48, n), None, "{n:?}");
        }
    }

    const GRID: &[u8] = sample!("grid-alpha-150x140");

    /// 2×2 のタイル。端のタイルは余りが切られ、透明も同じ並びのタイルになっている。
    #[test]
    fn tiles_and_their_alpha_are_put_together() {
        let image = decode(GRID).unwrap();
        assert_eq!(image.dimensions(), (150, 140));
        let [red, green, blue, white] = corners(&image);
        assert_eq!([red[3], green[3], white[3]], [0, 255, 255]);
        assert!(blue[3].abs_diff(128) <= 2, "{blue:?}");
        for (x, y) in [(140, 10), (80, 60), (149, 64)] {
            let p = image.get_pixel(x, y).0;
            assert!(
                p[1].abs_diff(GREEN[1]) <= 6 && p[3] > 250,
                "({x}, {y}) {p:?}"
            );
        }
        for (x, y) in [(80, 75), (149, 139), (100, 130)] {
            let p = image.get_pixel(x, y).0;
            assert!(
                p[0].abs_diff(WHITE[0]) <= 6 && p[3] > 250,
                "({x}, {y}) {p:?}"
            );
        }
    }

    /// 並びの記述（版・旗・行 − 1・列 − 1・幅・高さ）を書き換えた物は、推測で並べずに断る。
    #[test]
    fn a_broken_layout_is_refused() {
        let layout = [0, 0, 1, 1, 0, 150, 0, 140];
        let at: Vec<usize> = (0..GRID.len() - 8)
            .filter(|&i| GRID[i..i + 8] == layout)
            .collect();
        assert_eq!(at.len(), 1, "色と透明で 1 つの記述を使い回している");
        for (broken, why) in [
            ([1, 0, 1, 1, 0, 150, 0, 140], "layout"),   // 知らない版
            ([0, 0, 1, 1, 0, 0, 0, 140], "layout"),     // 幅 0
            ([0, 0, 1, 2, 0, 150, 0, 140], "4 tiles"),  // 枚数が合わない
            ([0, 0, 0, 3, 0, 150, 0, 140], "tiles of"), // 枚数は合うが、並びが合わない
            ([0, 0, 1, 1, 1, 150, 0, 140], "tiles of"), // タイルでは埋まらない
            ([0, 0, 1, 1, 0, 20, 0, 140], "tiles of"),  // タイルが丸ごと余る
            ([0, 0, 1, 1, 255, 255, 255, 255], "too large"),
            ([0, 1, 1, 1, 0, 150, 0, 140], ""), // 幅と高さが 4 バイトずつのはず
        ] {
            let mut bytes = GRID.to_vec();
            bytes[at[0]..at[0] + 8].copy_from_slice(&broken);
            let e = decode(&bytes).unwrap_err();
            assert!(e.contains(why), "{broken:?}: {e}");
        }
    }

    /// 途中で切れた物・書き換わった物は、落ちずに理由か絵を返す。
    /// 🚨 `rav1d` の入口は `extern "C"` なので、中の panic は捕まえられず**プロセスごと落ちる**。
    /// 公開中の rav1d 1.1.0 は壊れた AV1 でいつもそうなる（ここが赤になる）。
    #[test]
    fn broken_files_do_not_take_the_process_down() {
        for bytes in [&sample!("quad-8-420-limited")[..], sample!("quad-10-444")] {
            for end in 0..bytes.len() {
                assert!(decode(&bytes[..end]).is_err(), "{end} バイトで切れた");
            }
            for i in 0..bytes.len() {
                for bit in [0x01, 0x10, 0x80] {
                    let mut broken = bytes.to_vec();
                    broken[i] ^= bit;
                    let _ = decode(&broken);
                }
            }
        }
    }

    #[test]
    fn a_size_that_is_a_lie_is_refused_before_memory_is_taken() {
        let bytes = sample!("quad-10-444");
        let size = [0, 0, 0, 48, 0, 0, 0, 32];
        let at = bytes.windows(8).position(|w| w == size).unwrap();
        let mut lie = bytes.to_vec();
        lie[at..at + 8].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        assert_eq!(decode(&lie).unwrap_err(), "too large (65536x65536)");
    }
}
