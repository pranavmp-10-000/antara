//! `diff --visual`: before, after and overlay images, drawn by `kicad-cli`.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use antara_core::repo::Snapshot;
use antara_core::{Error, REPO_DIR, Repo, Result, is_under};
use antara_kicad::sexpr::Document;
use antara_kicad::{BOARD, SCHEMATIC, geometry};

use crate::text::line;

/// Files that `kicad-cli` may need beside a design.
const NEEDED: &[&str] = &[
    SCHEMATIC,
    BOARD,
    ".kicad_pro",
    ".kicad_wks",
    ".kicad_sym",
    "sym-lib-table",
    "fp-lib-table",
];

/// Colours of the overlay. What both sides share multiplies to near black.
const OLD: (f64, f64, f64) = (0.90, 0.15, 0.15);
const NEW: (f64, f64, f64) = (0.05, 0.60, 0.75);

/// One drawing on both sides.
struct Pair {
    name: String,
    old: Option<String>,
    new: Option<String>,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    Error::io(path)
}

fn kicad() -> OsString {
    std::env::var_os("ANTARA_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into())
}

/// Runs `kicad-cli`; the error holds what it said.
fn run(args: &[&std::ffi::OsStr]) -> Result<()> {
    let program = kicad();
    let out = Command::new(&program).args(args).output().map_err(|e| {
        let program = program.to_string_lossy();
        Error::NotFound(format!(
            "cannot run {program}: {e}\n--visual needs KiCad 8 or newer; if kicad-cli is not on \
             PATH, set ANTARA_KICAD_CLI to it"
        ))
    })?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let said = said
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("no message");
    Err(Error::Invalid(format!("kicad-cli failed: {said}")))
}

/// Writes the KiCad files of a snapshot to `dir`.
fn export(repo: &Repo, snapshot: &Snapshot, dir: &Path) -> Result<()> {
    for path in snapshot
        .files
        .keys()
        .filter(|p| NEEDED.iter().any(|end| p.ends_with(end)))
    {
        if let Some(content) = repo.read(snapshot, path)? {
            let to = dir.join(path);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(io(parent))?;
            }
            std::fs::write(&to, content).map_err(io(&to))?;
        }
    }
    Ok(())
}

/// Copper, silkscreen, mask and outline layers of a board.
fn layers(board: &Path) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(board).map_err(io(board))?;
    let doc = Document::parse(&text)?;
    let layers = doc.root("kicad_pcb")?.get("layers");
    let names = layers
        .iter()
        .flat_map(|l| l.items().skip(1))
        .map(|l| l.arg(1).into_owned());
    let drawn = |l: &String| {
        [".Cu", ".SilkS", ".Silkscreen", ".Mask"]
            .iter()
            .any(|end| l.ends_with(end))
            || l == "Edge.Cuts"
    };
    Ok(names.filter(drawn).collect())
}

/// Draws one design file into `out` and returns the drawings by name. Every
/// drawing uses the whole page, so that both sides line up.
fn draw(file: &Path, out: &Path) -> Result<Vec<(String, String)>> {
    std::fs::create_dir_all(out).map_err(io(out))?;
    let (file_arg, out_arg) = (file.as_os_str(), out.as_os_str());
    if file.to_string_lossy().ends_with(SCHEMATIC) {
        let args = [
            "sch",
            "export",
            "svg",
            "--black-and-white",
            "--no-background-color",
            "-o",
        ];
        let mut args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_ref()).collect();
        args.extend([out_arg, file_arg]);
        run(&args)?;
    } else {
        for layer in layers(file)? {
            let svg = out.join(format!("{}.svg", layer.replace(['.', '/'], "_")));
            let with_edge = match layer.as_str() {
                "Edge.Cuts" => layer.clone(),
                _ => format!("{layer},Edge.Cuts"),
            };
            let args = [
                "pcb",
                "export",
                "svg",
                "--black-and-white",
                "--exclude-drawing-sheet",
            ];
            let mut args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_ref()).collect();
            // KiCad 9 wants to be told that the output is one file, 8 does
            // not know the option.
            let single: &std::ffi::OsStr = "--mode-single".as_ref();
            args.extend([
                "-l".as_ref(),
                with_edge.as_ref(),
                "-o".as_ref(),
                svg.as_os_str(),
            ]);
            args.push(file_arg);
            let mut modern = args.clone();
            modern.insert(3, single);
            if run(&modern).is_err() {
                run(&args)?;
            }
        }
    }
    let mut found = Vec::new();
    for entry in std::fs::read_dir(out).map_err(io(out))? {
        let path = entry.map_err(io(out))?.path();
        if path.extension().is_some_and(|e| e == "svg") {
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            found.push((name, std::fs::read_to_string(&path).map_err(io(&path))?));
        }
    }
    found.sort();
    Ok(found)
}

/// The `<svg ...>` tag of a file and what is inside it.
fn split(svg: &str) -> Option<(&str, &str)> {
    let start = svg.find("<svg")?;
    let body = start + svg[start..].find('>')? + 1;
    Some((&svg[start..body], &svg[body..svg.rfind("</svg>")?]))
}

/// The value of an attribute of a tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let rest = &tag[start..];
    Some(&rest[..rest.find('"')?])
}

/// A part of the page in millimetres: left, top, right, bottom.
type Frame = (f64, f64, f64, f64);

/// Space around a board, in millimetres.
const MARGIN: f64 = 3.0;

/// The part of the page that a board covers.
fn frame(board: &Path) -> Option<Frame> {
    let text = std::fs::read_to_string(board).ok()?;
    let doc = Document::parse(&text).ok()?;
    let ((left, top), (width, height)) = geometry::frame(doc.root("kicad_pcb").ok()?)?;
    let mm = |nm: i64| nm as f64 / 1e6;
    let (right, bottom) = (mm(left + width) + MARGIN, mm(top + height) + MARGIN);
    Some((mm(left) - MARGIN, mm(top) - MARGIN, right, bottom))
}

fn union(a: Option<Frame>, b: Option<Frame>) -> Option<Frame> {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))),
        (a, b) => a.or(b),
    }
}

/// Cuts a drawing down to a part of the page. Leaves it alone if its
/// coordinates are not the millimetres of the page.
fn crop(svg: &str, (left, top, right, bottom): Frame) -> Option<String> {
    let (tag, _) = split(svg)?;
    let (width, height) = (attribute(tag, "width")?, attribute(tag, "height")?);
    let view = attribute(tag, "viewBox")?;
    let page: Vec<f64> = view
        .split(' ')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let [x, y, page_width, page_height] = page[..] else {
        return None;
    };
    let millimetres: f64 = width.strip_suffix("mm")?.parse().ok()?;
    if (x, y) != (0.0, 0.0) || page_width != millimetres {
        return None;
    }
    if left >= page_width || top >= page_height || right <= 0.0 || bottom <= 0.0 {
        return None;
    }
    let (w, h) = (right - left, bottom - top);
    let new = tag
        .replacen(
            &format!("width=\"{width}\""),
            &format!("width=\"{w:.4}mm\""),
            1,
        )
        .replacen(
            &format!("height=\"{height}\""),
            &format!("height=\"{h:.4}mm\""),
            1,
        )
        .replacen(view, &format!("{left:.4} {top:.4} {w:.4} {h:.4}"), 1);
    Some(svg.replacen(tag, &new, 1))
}

/// What is drawn, without the title and description, which hold the time.
fn drawing(svg: &str) -> String {
    let mut out = svg.to_owned();
    for name in ["title", "desc"] {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        while let Some(start) = out.find(&open)
            && let Some(end) = out[start..].find(&close)
        {
            out.replace_range(start..start + end + close.len(), "");
        }
    }
    out
}

/// Both sides on top of each other: what went in red, what came in blue, and
/// what stayed in black.
fn overlay(old: Option<&str>, new: Option<&str>) -> Option<String> {
    let tint = |id: &str, (r, g, b): (f64, f64, f64)| {
        // Ink becomes the colour, white becomes transparent.
        format!(
            "<filter id=\"{id}\" color-interpolation-filters=\"sRGB\"><feColorMatrix values=\"\
             0 0 0 0 {r} 0 0 0 0 {g} 0 0 0 0 {b} -.3333 -.3333 -.3333 1 0\"/></filter>"
        )
    };
    let sides = [old.map(|s| (s, "old")), new.map(|s| (s, "new"))];
    let mut body = String::new();
    let mut frame = None;
    for (svg, id) in sides.into_iter().flatten() {
        let (tag, inside) = split(svg)?;
        frame = Some((
            attribute(tag, "width")?,
            attribute(tag, "height")?,
            attribute(tag, "viewBox")?,
        ));
        let (width, height, view) = frame?;
        let _ = writeln!(
            body,
            "<g style=\"mix-blend-mode:multiply\"><g filter=\"url(#{id})\">\
             <svg width=\"{width}\" height=\"{height}\" viewBox=\"{view}\">{inside}</svg></g></g>"
        );
    }
    let (width, height, _) = frame?;
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         width=\"{width}\" height=\"{height}\" style=\"isolation:isolate\">\n<defs>{}{}</defs>\n\
         <rect width=\"100%\" height=\"100%\" fill=\"white\"/>\n{body}</svg>\n",
        tint("old", OLD),
        tint("new", NEW)
    ))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

/// Percent-encodes a relative path for a link.
fn link(path: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b);
    path.bytes()
        .map(|b| {
            if plain(b) {
                char::from(b).into()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The design files to draw: changed boards, and the root of every schematic
/// of which some sheet changed.
fn designs(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    files: &[String],
) -> Result<BTreeSet<String>> {
    let changed: BTreeSet<String> = antara_core::repo::changes(&old.files, &new.files)
        .into_iter()
        .map(|(path, _)| path)
        .filter(|p| files.is_empty() || files.iter().any(|f| is_under(p, f)))
        .collect();
    let mut out: BTreeSet<String> = changed
        .iter()
        .filter(|p| p.ends_with(BOARD))
        .cloned()
        .collect();
    if changed.iter().any(|p| p.ends_with(SCHEMATIC)) {
        for snapshot in [old, new] {
            for (root, sheets) in crate::design::schematic_roots(repo, snapshot)? {
                if sheets.iter().any(|s| changed.contains(s)) {
                    out.insert(root);
                }
            }
        }
    }
    Ok(out)
}

/// Marks a directory that `--visual` may write to again.
const MARKER: &str = ".antara-visual";
/// What it writes there.
const PAGE: &str = "index.html";
const IMAGES: &str = "images";

/// Prepares a directory for the images: a new or empty one, or one that holds
/// earlier images, which go. Never touches anything else.
fn claim(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(io(dir))?;
    let marker = dir.join(MARKER);
    if !marker.exists() {
        if std::fs::read_dir(dir).map_err(io(dir))?.next().is_some() {
            let dir = dir.display();
            return Err(Error::Refused(format!(
                "{dir} has other files in it; use a new directory"
            )));
        }
        return std::fs::write(&marker, "").map_err(io(&marker));
    }
    let (page, images) = (dir.join(PAGE), dir.join(IMAGES));
    if page.exists() {
        std::fs::remove_file(&page).map_err(io(&page))?;
    }
    if images.exists() {
        std::fs::remove_dir_all(&images).map_err(io(&images))?;
    }
    Ok(())
}

/// Draws what differs into `out` and returns what to print.
pub fn diff(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    files: &[String],
    out: Option<PathBuf>,
    title: &str,
) -> Result<String> {
    let designs = designs(repo, old, new, files)?;
    if designs.is_empty() {
        return Ok("No schematic or board changed\n".into());
    }
    let mine = repo.root().join(REPO_DIR).join("visual");
    let work = mine.join("work");
    let out = out.unwrap_or_else(|| mine.clone());
    claim(&out)?;
    if work.exists() {
        std::fs::remove_dir_all(&work).map_err(io(&work))?;
    }
    std::fs::create_dir_all(&work).map_err(io(&work))?;
    let result = draw_all(repo, old, new, &designs, &work, &out, title);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn draw_all(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    designs: &BTreeSet<String>,
    work: &Path,
    out: &Path,
    title: &str,
) -> Result<String> {
    // An absolute path, because kicad-cli may run somewhere else.
    let work = work.canonicalize().map_err(io(work))?;
    let sides = [(old, work.join("old")), (new, work.join("new"))];
    for (snapshot, dir) in &sides {
        export(repo, snapshot, dir)?;
    }
    let mut page = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{0}</title>\
         <style>body{{font:16px sans-serif;margin:2em}}img{{width:100%;border:1px solid #ccc}}\
         .row{{display:grid;grid-template-columns:1fr 1fr;gap:1em}}</style>\n<h1>{0}</h1>\n\
         <p>Overlay: <b style=\"color:#e62626\">removed</b>, \
         <b style=\"color:#0d99bf\">added</b>, <b>unchanged</b>.</p>\n",
        escape(title)
    );
    let mut text = String::new();
    let mut count = 0;
    for (n, design) in designs.iter().enumerate() {
        let mut drawn = Vec::new();
        for (snapshot, dir) in &sides {
            let to = dir.join(format!("svg-{n}"));
            let has = snapshot.files.contains_key(design);
            drawn.push(if has {
                draw(&dir.join(design), &to)?
            } else {
                vec![]
            });
        }
        let (after, before) = (
            drawn.pop().unwrap_or_default(),
            drawn.pop().unwrap_or_default(),
        );
        let part = match design.ends_with(BOARD) {
            true => union(
                frame(&sides[0].1.join(design)),
                frame(&sides[1].1.join(design)),
            ),
            false => None,
        };
        let names: BTreeSet<&String> = before.iter().chain(&after).map(|(name, _)| name).collect();
        let find = |side: &[(String, String)], name: &str| {
            side.iter()
                .find(|(n, _)| n == name)
                .map(|(_, svg)| svg.clone())
        };
        let _ = writeln!(text, "{}", line(design));
        for name in names {
            let (old, new) = (find(&before, name), find(&after, name));
            let pair = Pair {
                name: name.clone(),
                old,
                new,
            };
            let same = |a: &String| pair.new.as_ref().is_some_and(|b| drawing(a) == drawing(b));
            if pair.old.as_ref().is_some_and(same) {
                continue;
            }
            count += 1;
            let crop = |svg: String| part.and_then(|p| crop(&svg, p)).unwrap_or(svg);
            let pair = Pair {
                old: pair.old.map(crop),
                new: pair.new.map(crop),
                ..pair
            };
            write_pair(design, &pair, out, &mut page, &mut text)?;
        }
    }
    let index = out.join(PAGE);
    std::fs::write(&index, page).map_err(io(&index))?;
    if count == 0 {
        text.push_str("  no visible difference\n");
    }
    let _ = writeln!(text, "\nOpen {}", index.display());
    Ok(text)
}

/// Saves the images of one drawing and adds them to the page.
fn write_pair(
    design: &str,
    pair: &Pair,
    out: &Path,
    page: &mut String,
    text: &mut String,
) -> Result<()> {
    let dir = out.join(IMAGES).join(design);
    std::fs::create_dir_all(&dir).map_err(io(&dir))?;
    let _ = writeln!(page, "<h2>{} {}</h2>", escape(design), escape(&pair.name));
    let mut save = |kind: &str, svg: Option<&str>| -> Result<Option<String>> {
        let Some(svg) = svg else { return Ok(None) };
        let file = format!("{}.{kind}.svg", pair.name);
        let path = dir.join(&file);
        std::fs::write(&path, svg).map_err(io(&path))?;
        let _ = writeln!(text, "  {}", line(&path.display().to_string()));
        Ok(Some(link(&format!("{IMAGES}/{design}/{file}"))))
    };
    let both = overlay(pair.old.as_deref(), pair.new.as_deref());
    let both = save("overlay", both.as_deref())?;
    let before = save("before", pair.old.as_deref())?;
    let after = save("after", pair.new.as_deref())?;
    if let Some(src) = both {
        let _ = writeln!(
            page,
            "<a href=\"{src}\"><img src=\"{src}\" alt=\"overlay\"></a>"
        );
    }
    page.push_str("<div class=\"row\">");
    for (src, what) in [(before, "before"), (after, "after")] {
        let image = match src {
            Some(src) => format!("<a href=\"{src}\"><img src=\"{src}\" alt=\"{what}\"></a>"),
            None => "<p>not there</p>".into(),
        };
        let _ = write!(page, "<div><h3>{what}</h3>{image}</div>");
    }
    page.push_str("</div>\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = "<?xml version=\"1.0\"?>\n<svg xmlns=\"x\" width=\"10mm\" height=\"5mm\" \
                       viewBox=\"0 0 10 5\">\n<title>t 1</title>\n<path d=\"M0 0\"/>\n</svg>\n";

    #[test]
    fn overlays_both_sides() {
        let both = overlay(Some(SVG), Some(SVG)).unwrap();
        assert_eq!(both.matches("<path d=\"M0 0\"/>").count(), 2);
        assert!(both.contains("width=\"10mm\"") && both.contains("viewBox=\"0 0 10 5\""));
        assert_eq!(
            overlay(None, Some(SVG)).unwrap().matches("<path").count(),
            1
        );
        assert!(overlay(None, None).is_none() && overlay(Some("nonsense"), None).is_none());
    }

    #[test]
    fn crops_to_the_board() {
        let cut = crop(SVG, (1.0, 2.0, 4.0, 5.0)).unwrap();
        assert!(
            cut.contains("width=\"3.0000mm\" height=\"3.0000mm\""),
            "{cut}"
        );
        assert!(
            cut.contains("viewBox=\"1.0000 2.0000 3.0000 3.0000\""),
            "{cut}"
        );
        // Somewhere else, or in other units.
        assert!(crop(SVG, (20.0, 2.0, 24.0, 5.0)).is_none());
        assert!(crop(&SVG.replace("10mm", "20mm"), (1.0, 2.0, 4.0, 5.0)).is_none());
    }

    #[test]
    fn the_title_is_not_part_of_the_drawing() {
        assert_eq!(drawing(SVG), drawing(&SVG.replace("t 1", "t 2")));
        assert_ne!(drawing(SVG), drawing(&SVG.replace("M0 0", "M1 0")));
        assert_eq!(drawing("<title>unclosed"), "<title>unclosed");
    }
}
