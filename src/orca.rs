//! Reads printer bed sizes from the OrcaSlicer configuration folder.
//!
//! OrcaSlicer ships its vendor printers as binary `.opc` bundles in `system/`.
//! The container is undocumented, so this layout was worked out from the files
//! themselves (magic `ZCRO`, version 2) and every read is bounds-checked:
//!
//! - header: magic, `u32` version, 16 bytes of size and checksum, two texts
//!   (vendor, version), then the table of setting names and one `u16` type per name;
//! - a machine record: name, `machine/<name>.json`, `u32` entry count, the entries,
//!   `inherits`, two zero `u64`, `instantiation` (`"true"` for selectable printers);
//! - an entry: `u16` index into the name table, then a value encoded by that name's
//!   type. Bit `0x4000` marks a vector, which starts with a `u64` count.
//!
//! A bundle that does not match is reported and skipped. Printers created by the
//! user are plain JSON under `user/` and may inherit from a bundled printer.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use crate::bed::DIMENSION_RANGE;

const MAGIC: &[u8; 4] = b"ZCRO";
const SUPPORTED_VERSION: u32 = 2;
const MACHINE_PREFIX: &str = "machine/";
const VECTOR: u16 = 0x4000;
const ENUM: u16 = 9;
const MAX_INHERITANCE: usize = 16;
const MAX_FOLDER_DEPTH: usize = 4;

type Profiles = HashMap<String, Profile>;

#[derive(Clone, Debug, Default, PartialEq)]
struct Profile {
    inherits: Option<String>,
    area: Option<Vec<[f64; 2]>>,
    height: Option<f64>,
    selectable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    pub name: String,
    /// Width (X), depth (Y) and height (Z) in millimetres.
    pub bed: [f32; 3],
    /// Created by the user, as opposed to shipped with OrcaSlicer.
    pub custom: bool,
}

#[derive(Debug, Default)]
pub struct Library {
    pub folder: Option<PathBuf>,
    pub printers: Vec<Printer>,
    /// Files that exist but are not in a format this reader understands.
    pub unreadable: Vec<String>,
    active: Option<String>,
}

impl Library {
    pub fn find(&self, name: &str) -> Option<&Printer> {
        self.printers.iter().find(|printer| printer.name == name)
    }

    /// The printer currently selected in OrcaSlicer.
    pub fn active(&self) -> Option<&Printer> {
        self.active.as_deref().and_then(|name| self.find(name))
    }
}

pub fn load() -> Library {
    config_dir().map_or_else(Library::default, |folder| load_from(&folder))
}

pub fn load_from(folder: &Path) -> Library {
    let mut unreadable = Vec::new();
    let mut bundles = Vec::new();

    for path in sorted_entries(&folder.join("system")) {
        if path.extension().is_some_and(|extension| extension == "opc") {
            match fs::read(&path).ok().and_then(|bytes| parse_bundle(&bytes)) {
                Some(profiles) => bundles.push(profiles),
                None => unreadable.push(file_name(&path)),
            }
        } else if path.is_dir() {
            // Older OrcaSlicer releases keep one folder of JSON profiles per vendor.
            let mut vendor = Profiles::new();
            collect_json(&path, 0, &mut vendor);
            if !vendor.is_empty() {
                bundles.push(vendor);
            }
        }
    }

    let mut user = Profiles::new();
    collect_json(&folder.join("user"), 0, &mut user);

    Library {
        folder: Some(folder.to_path_buf()),
        printers: assemble(&bundles, &user),
        unreadable,
        active: active_printer(folder),
    }
}

fn config_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut candidates = Vec::new();
    if cfg!(windows) {
        candidates.extend(var("APPDATA").map(|dir| dir.join("OrcaSlicer")));
    } else if cfg!(target_os = "macos") {
        candidates
            .extend(var("HOME").map(|dir| dir.join("Library/Application Support/OrcaSlicer")));
    } else {
        let home = var("HOME");
        candidates.extend(
            var("XDG_CONFIG_HOME")
                .or_else(|| home.as_ref().map(|dir| dir.join(".config")))
                .map(|dir| dir.join("OrcaSlicer")),
        );
        candidates.extend(
            home.map(|dir| dir.join(".var/app/io.github.softfever.OrcaSlicer/config/OrcaSlicer")),
        );
    }
    candidates.into_iter().find(|dir| dir.is_dir())
}

fn active_printer(folder: &Path) -> Option<String> {
    let text = fs::read_to_string(folder.join("OrcaSlicer.conf")).ok()?;
    // The file is JSON followed by a `# MD5 checksum` line, so read one value and stop.
    let config = serde_json::Deserializer::from_str(&text)
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    config["presets"]["machine"].as_str().map(str::to_owned)
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Collects every JSON file that sits in a folder named `machine`.
fn collect_json(dir: &Path, depth: usize, profiles: &mut Profiles) {
    if depth > MAX_FOLDER_DEPTH {
        return;
    }
    for path in sorted_entries(dir) {
        if path.is_dir() {
            collect_json(&path, depth + 1, profiles);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && dir.file_name().is_some_and(|name| name == "machine")
        {
            let Some(value) = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            else {
                continue;
            };
            let name = value["name"].as_str().map(str::to_owned).or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            });
            if let Some(name) = name {
                profiles.insert(name, json_profile(&value));
            }
        }
    }
}

fn json_profile(value: &serde_json::Value) -> Profile {
    let text = |key: &str| value[key].as_str();
    let area = value["printable_area"].as_array().map(|points| {
        points
            .iter()
            .filter_map(|point| parse_point(point.as_str()?))
            .collect::<Vec<_>>()
    });
    let height = &value["printable_height"];
    Profile {
        inherits: text("inherits")
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        area: area.filter(|points| !points.is_empty()),
        height: height
            .as_str()
            .and_then(|text| text.trim().parse().ok())
            .or_else(|| height.as_f64()),
        selectable: text("instantiation") != Some("false"),
    }
}

fn parse_point(text: &str) -> Option<[f64; 2]> {
    let (x, y) = text.split_once('x')?;
    Some([x.trim().parse().ok()?, y.trim().parse().ok()?])
}

fn assemble(bundles: &[Profiles], user: &Profiles) -> Vec<Printer> {
    let mut printers: HashMap<String, Printer> = HashMap::new();

    for (index, bundle) in bundles.iter().enumerate() {
        let scopes: Vec<&Profiles> = std::iter::once(bundle)
            .chain(
                bundles
                    .iter()
                    .enumerate()
                    .filter(|(other, _)| *other != index)
                    .map(|(_, other)| other),
            )
            .collect();
        for (name, profile) in bundle {
            if profile.selectable
                && let Some(bed) = bed_of(name, &scopes)
            {
                printers.insert(
                    name.clone(),
                    Printer {
                        name: name.clone(),
                        bed,
                        custom: false,
                    },
                );
            }
        }
    }

    let scopes: Vec<&Profiles> = std::iter::once(user).chain(bundles).collect();
    for (name, profile) in user {
        if profile.selectable
            && let Some(bed) = bed_of(name, &scopes)
        {
            printers.insert(
                name.clone(),
                Printer {
                    name: name.clone(),
                    bed,
                    custom: true,
                },
            );
        }
    }

    let mut printers: Vec<Printer> = printers.into_values().collect();
    printers.sort_by_cached_key(|printer| (!printer.custom, printer.name.to_lowercase()));
    printers
}

/// Follows `inherits` until both the printable area and the height are found.
fn bed_of(name: &str, scopes: &[&Profiles]) -> Option<[f32; 3]> {
    let mut area = None;
    let mut height = None;
    let mut current = name;
    for _ in 0..MAX_INHERITANCE {
        let profile = scopes.iter().find_map(|scope| scope.get(current))?;
        area = area.or(profile.area.as_deref());
        height = height.or(profile.height);
        if area.is_some() && height.is_some() {
            break;
        }
        current = profile.inherits.as_deref()?;
    }
    bed_size(area?, height?)
}

fn bed_size(area: &[[f64; 2]], height: f64) -> Option<[f32; 3]> {
    let span = |axis: usize| {
        let low = area
            .iter()
            .map(|point| point[axis])
            .fold(f64::INFINITY, f64::min);
        let high = area
            .iter()
            .map(|point| point[axis])
            .fold(f64::NEG_INFINITY, f64::max);
        high - low
    };
    let size = [span(0), span(1), height].map(|value| ((value * 100.0).round() / 100.0) as f32);
    size.iter()
        .all(|value| DIMENSION_RANGE.contains(value))
        .then_some(size)
}

struct Keys {
    types: Vec<u16>,
    area: Option<usize>,
    height: Option<usize>,
}

fn parse_bundle(bytes: &[u8]) -> Option<Profiles> {
    let mut reader = Reader::new(bytes, 0);
    if reader.take(MAGIC.len())? != MAGIC || reader.u32()? != SUPPORTED_VERSION {
        return None;
    }
    reader.take(16)?;
    reader.text()?;
    reader.text()?;

    let count = reader.count()?;
    let names = (0..count)
        .map(|_| reader.text())
        .collect::<Option<Vec<_>>>()?;
    if reader.count()? != count {
        return None;
    }
    let types = (0..count)
        .map(|_| reader.u16())
        .collect::<Option<Vec<_>>>()?;
    let position = |wanted: &str| names.iter().position(|name| *name == wanted);
    let keys = Keys {
        area: position("printable_area"),
        height: position("printable_height"),
        types,
    };
    let mut profiles = Profiles::new();
    // Bundles such as the filament library have no printer settings to read.
    if keys.area.is_none() || keys.height.is_none() {
        return Some(profiles);
    }

    let marker = MACHINE_PREFIX.as_bytes();
    let mut from = 0;
    while let Some(offset) = bytes[from..]
        .windows(marker.len())
        .position(|window| window == marker)
    {
        let at = from + offset;
        from = at + 1;
        if let Some((name, profile)) = record_at(bytes, at, &keys) {
            profiles.insert(name, profile);
        }
    }
    Some(profiles)
}

/// `at` points at the `machine/` of a record's file path.
fn record_at(bytes: &[u8], at: usize, keys: &Keys) -> Option<(String, Profile)> {
    let mut length = Reader::new(bytes, at.checked_sub(8)?);
    let path = std::str::from_utf8(bytes.get(at..at.checked_add(length.count()?)?)?).ok()?;
    let name = path.strip_prefix(MACHINE_PREFIX)?.strip_suffix(".json")?;
    // The name is stored as text right before the path.
    let start = at.checked_sub(16)?.checked_sub(name.len())?;

    let mut reader = Reader::new(bytes, start);
    if reader.text()? != name || reader.text()? != path {
        return None;
    }
    let mut profile = Profile::default();
    for _ in 0..reader.u32()? {
        let key = usize::from(reader.u16()?);
        let field = field(&mut reader, *keys.types.get(key)?)?;
        if Some(key) == keys.area {
            profile.area = field.points();
        } else if Some(key) == keys.height
            && let Field::Number(height) = field
        {
            profile.height = Some(height);
        }
    }
    let inherits = reader.text()?;
    if reader.u64()? != 0 || reader.u64()? != 0 {
        return None;
    }
    profile.selectable = reader.text()? == "true";
    profile.inherits = (!inherits.is_empty()).then(|| inherits.to_owned());
    Some((name.to_owned(), profile))
}

enum Field {
    Number(f64),
    Point([f64; 2]),
    List(Vec<Field>),
    Other,
}

impl Field {
    fn points(self) -> Option<Vec<[f64; 2]>> {
        let Field::List(items) = self else {
            return None;
        };
        items
            .into_iter()
            .map(|item| match item {
                Field::Point(point) => Some(point),
                _ => None,
            })
            .collect()
    }
}

fn field(reader: &mut Reader, kind: u16) -> Option<Field> {
    let base = kind & !VECTOR;
    if base == ENUM {
        // Enumerations are a `u32` count of `u16` indices, also when they are vectors.
        let count = usize::try_from(reader.u32()?).ok()?;
        reader.take(count.checked_mul(2)?)?;
        return Some(Field::Other);
    }
    if kind & VECTOR != 0 {
        let count = reader.count()?;
        let items = (0..count)
            .map(|_| scalar(reader, base))
            .collect::<Option<Vec<_>>>()?;
        return Some(Field::List(items));
    }
    scalar(reader, base)
}

fn scalar(reader: &mut Reader, base: u16) -> Option<Field> {
    Some(match base {
        1 | 4 | 5 => Field::Number(reader.f64()?),
        2 => Field::Number(f64::from(i32::from_le_bytes(reader.array()?))),
        3 => {
            reader.text()?;
            Field::Other
        }
        6 => Field::Point([reader.f64()?, reader.f64()?]),
        8 => {
            reader.take(1)?;
            Field::Other
        }
        _ => return None,
    })
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], position: usize) -> Self {
        Self { bytes, position }
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(length)?;
        let slice = self.bytes.get(self.position..end)?;
        self.position = end;
        Some(slice)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.array()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.array()?))
    }

    /// A `u64` length or count. Every item takes at least one byte, so a count
    /// larger than what is left is corrupt and is refused before allocating.
    fn count(&mut self) -> Option<usize> {
        let count = usize::try_from(self.u64()?).ok()?;
        (count <= self.bytes.len() - self.position).then_some(count)
    }

    fn text(&mut self) -> Option<&'a str> {
        let length = self.count()?;
        std::str::from_utf8(self.take(length)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: u16 = 0;
    const HEIGHT: u16 = 1;
    const NOZZLE: u16 = 2;
    const FLAVOR: u16 = 3;

    fn text(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }

    fn area(points: &[[f64; 2]]) -> Vec<u8> {
        let mut out = (points.len() as u64).to_le_bytes().to_vec();
        for point in points {
            out.extend(point[0].to_le_bytes());
            out.extend(point[1].to_le_bytes());
        }
        out
    }

    fn rectangle(low: [f64; 2], high: [f64; 2]) -> Vec<u8> {
        area(&[low, [high[0], low[1]], high, [low[0], high[1]]])
    }

    fn number(value: f64) -> Vec<u8> {
        value.to_le_bytes().to_vec()
    }

    fn nozzle(value: f64) -> Vec<u8> {
        let mut out = 1u64.to_le_bytes().to_vec();
        out.extend(value.to_le_bytes());
        out
    }

    fn flavor() -> Vec<u8> {
        let mut out = 1u32.to_le_bytes().to_vec();
        out.extend(5u16.to_le_bytes());
        out
    }

    fn record(name: &str, entries: &[(u16, Vec<u8>)], inherits: &str, selectable: bool) -> Vec<u8> {
        let mut out = Vec::new();
        text(&mut out, "setting-id");
        text(&mut out, name);
        text(&mut out, &format!("machine/{name}.json"));
        out.extend((entries.len() as u32).to_le_bytes());
        for (key, data) in entries {
            out.extend(key.to_le_bytes());
            out.extend(data);
        }
        text(&mut out, inherits);
        out.extend([0; 16]);
        text(&mut out, if selectable { "true" } else { "false" });
        out
    }

    fn bundle(records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(SUPPORTED_VERSION.to_le_bytes());
        out.extend([0; 16]);
        text(&mut out, "Test");
        text(&mut out, "1.0");
        let names = [
            "printable_area",
            "printable_height",
            "nozzle_diameter",
            "gcode_flavor",
        ];
        out.extend((names.len() as u64).to_le_bytes());
        for name in names {
            text(&mut out, name);
        }
        out.extend((names.len() as u64).to_le_bytes());
        for kind in [VECTOR | 6, 1, VECTOR | 1, ENUM] {
            out.extend(kind.to_le_bytes());
        }
        text(&mut out, "machine/ in unrelated text");
        for record in records {
            out.extend(record);
        }
        out
    }

    fn base() -> Vec<u8> {
        record(
            "fdm_base",
            &[
                (AREA, rectangle([0.0, 0.0], [220.0, 200.0])),
                (HEIGHT, number(250.0)),
                (FLAVOR, flavor()),
            ],
            "",
            false,
        )
    }

    fn sizes(bytes: &[u8]) -> Vec<Printer> {
        assemble(&[parse_bundle(bytes).expect("bundle")], &Profiles::new())
    }

    #[test]
    fn child_inherits_area_and_height_and_the_base_is_hidden() {
        let child = record(
            "Test 0.4 nozzle",
            &[(NOZZLE, nozzle(0.4))],
            "fdm_base",
            true,
        );
        let printers = sizes(&bundle(&[base(), child]));
        assert_eq!(
            printers,
            [Printer {
                name: "Test 0.4 nozzle".into(),
                bed: [220.0, 200.0, 250.0],
                custom: false
            }]
        );
    }

    #[test]
    fn child_overrides_height_and_area_origin_does_not_matter() {
        let child = record(
            "Test 0.4 nozzle",
            &[
                (AREA, rectangle([-110.0, -100.0], [110.0, 100.0])),
                (HEIGHT, number(300.0)),
            ],
            "fdm_base",
            true,
        );
        assert_eq!(
            sizes(&bundle(&[base(), child]))[0].bed,
            [220.0, 200.0, 300.0]
        );
    }

    #[test]
    fn printer_without_any_size_is_left_out() {
        let orphan = record("Orphan", &[(NOZZLE, nozzle(0.4))], "", true);
        assert!(sizes(&bundle(&[orphan])).is_empty());
    }

    #[test]
    fn inheritance_loop_terminates() {
        let a = record("A", &[], "B", true);
        let b = record("B", &[], "A", true);
        assert!(sizes(&bundle(&[a, b])).is_empty());
    }

    #[test]
    fn unsupported_or_damaged_bundles_are_refused() {
        let good = bundle(&[base()]);
        let mut wrong_magic = good.clone();
        wrong_magic[0] = b'X';
        assert!(parse_bundle(&wrong_magic).is_none());
        let mut wrong_version = good.clone();
        wrong_version[4] = 3;
        assert!(parse_bundle(&wrong_version).is_none());
        assert!(parse_bundle(b"").is_none());
    }

    #[test]
    fn bundle_without_printer_settings_is_valid_and_empty() {
        let mut out = MAGIC.to_vec();
        out.extend(SUPPORTED_VERSION.to_le_bytes());
        out.extend([0; 16]);
        text(&mut out, "Library");
        text(&mut out, "1.0");
        out.extend(1u64.to_le_bytes());
        text(&mut out, "filament_type");
        out.extend(1u64.to_le_bytes());
        out.extend(3u16.to_le_bytes());
        assert_eq!(parse_bundle(&out), Some(Profiles::new()));
    }

    #[test]
    fn truncated_bundles_never_panic() {
        let bytes = bundle(&[
            base(),
            record(
                "Test 0.4 nozzle",
                &[(NOZZLE, nozzle(0.4))],
                "fdm_base",
                true,
            ),
        ]);
        for length in 0..bytes.len() {
            let _ = parse_bundle(&bytes[..length]);
        }
        for index in 0..bytes.len() {
            let mut corrupt = bytes.clone();
            corrupt[index] ^= 0xFF;
            let _ = parse_bundle(&corrupt);
        }
    }

    #[test]
    fn folder_with_bundle_user_preset_and_active_printer() {
        let folder = tempfile::tempdir().expect("temp dir");
        let root = folder.path();
        let child = record(
            "Test 0.4 nozzle",
            &[(NOZZLE, nozzle(0.4))],
            "fdm_base",
            true,
        );
        fs::create_dir_all(root.join("system")).unwrap();
        fs::write(root.join("system/Test.opc"), bundle(&[base(), child])).unwrap();
        fs::write(root.join("system/Broken.opc"), b"not a bundle").unwrap();

        fs::create_dir_all(root.join("system/Legacy/machine")).unwrap();
        fs::write(
            root.join("system/Legacy/machine/Old Printer.json"),
            r#"{"name":"Old Printer","instantiation":"true",
                "printable_area":["0x0","180x0","180x180","0x180"],"printable_height":"170"}"#,
        )
        .unwrap();

        fs::create_dir_all(root.join("user/default/_local/abc/machine")).unwrap();
        fs::write(
            root.join("user/default/_local/abc/machine/Mine.json"),
            r#"{"name":"Mine","inherits":"Test 0.4 nozzle","printable_height":"180"}"#,
        )
        .unwrap();
        fs::write(
            root.join("OrcaSlicer.conf"),
            "{\n\t\"presets\": {\n\t\t\"machine\": \"Mine\"\n\t}\n}\n# MD5 checksum 00\n",
        )
        .unwrap();

        let library = load_from(root);
        let names: Vec<&str> = library
            .printers
            .iter()
            .map(|printer| printer.name.as_str())
            .collect();
        assert_eq!(names, ["Mine", "Old Printer", "Test 0.4 nozzle"]);
        assert_eq!(library.find("Mine").unwrap().bed, [220.0, 200.0, 180.0]);
        assert!(library.find("Mine").unwrap().custom);
        assert_eq!(
            library.find("Old Printer").unwrap().bed,
            [180.0, 180.0, 170.0]
        );
        assert_eq!(
            library.active().map(|printer| printer.name.as_str()),
            Some("Mine")
        );
        assert_eq!(library.unreadable, ["Broken.opc"]);
    }

    #[test]
    fn missing_folder_gives_an_empty_library() {
        let library = load_from(Path::new("this/folder/does/not/exist"));
        assert!(library.printers.is_empty() && library.active().is_none());
    }

    /// Smoke test against the OrcaSlicer installed on this machine.
    #[test]
    #[ignore = "needs OrcaSlicer installed"]
    fn real_installation() {
        let library = load();
        println!("folder: {:?}", library.folder);
        println!("unreadable: {:?}", library.unreadable);
        println!("active: {:?}", library.active());
        println!("{} printers", library.printers.len());
        for printer in &library.printers {
            println!(
                "{} | {:?} | custom={}",
                printer.name, printer.bed, printer.custom
            );
        }
        assert!(!library.printers.is_empty());
    }
}
