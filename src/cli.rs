//! Command line: which image, mode and colour go on which monitor, at start and in `jfbg set`.

use std::path::PathBuf;

use crate::render::Mode;

pub const USAGE: &str = "\
usage: jfbg [-d] [-o OUTPUT] [-i IMAGE] [-m MODE] [-c COLOR] [-o OUTPUT ...]
       jfbg set [-o OUTPUT] [-i IMAGE|none] [-m MODE] [-c COLOR] [-o OUTPUT ...]

  -o, --output NAME   the monitor the next options are for, as `jff msg outputs` names it,
                      or * for every other monitor (what applies before any -o)
  -i, --image PATH    png, jpeg, webp, gif or bmp
  -m, --mode MODE     fill (default), fit, stretch, center or tile
  -c, --color RRGGBB  the colour of a plain wallpaper, or around a fit or center image
                      (black by default)
  -d, --daemon        run in the background: jfbg returns once the wallpaper is up, or says
                      why it could not start. Without it jfbg stays in the terminal
  -h, --help          this text
  -V, --version       the version

A monitor with no -o for it and no * gets nothing from jfbg.

`jfbg set` changes the jfbg that is running: only what you give changes, and without -o it is
every monitor. `-i none` takes the image away, leaving the colour.

example: jfbg --daemon -i ~/pics/day.jpg -o DP-2 -i ~/pics/wide.png -m fit -c 101018
         jfbg set -o DP-2 -i ~/pics/night.png";

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub output: String,
    pub image: Option<PathBuf>,
    pub mode: Mode,
    pub color: [u8; 3],
}

impl Spec {
    fn new(output: &str) -> Spec {
        Spec {
            output: output.to_owned(),
            image: None,
            mode: Mode::Fill,
            color: [0, 0, 0],
        }
    }
}

/// What one `-o` block (or the options before the first) asks for. A field left out is left as
/// it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    /// `None`: every monitor.
    pub output: Option<String>,
    /// `Some(None)`: no image (`-i none`).
    pub image: Option<Option<PathBuf>>,
    pub mode: Option<Mode>,
    pub color: Option<[u8; 3]>,
}

impl Patch {
    pub fn is_empty(&self) -> bool {
        self.image.is_none() && self.mode.is_none() && self.color.is_none()
    }

    fn apply(&self, spec: &mut Spec) {
        match &self.image {
            Some(Some(path)) => spec.image = Some(path.clone()),
            Some(None) => spec.image = None,
            None => {}
        }
        if let Some(mode) = self.mode {
            spec.mode = mode;
        }
        if let Some(color) = self.color {
            spec.color = color;
        }
    }

    /// The command line that parses back to this patch (what `jfbg set` sends).
    pub fn to_args(&self) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        if let Some(output) = &self.output {
            args.push("-o".to_owned());
            args.push(output.clone());
        }
        match &self.image {
            Some(Some(path)) => {
                args.push("-i".to_owned());
                args.push(path.to_string_lossy().into_owned());
            }
            Some(None) => {
                args.push("-i".to_owned());
                args.push("none".to_owned());
            }
            None => {}
        }
        if let Some(mode) = self.mode {
            args.push("-m".to_owned());
            args.push(mode.name().to_owned());
        }
        if let Some([r, g, b]) = self.color {
            args.push("-c".to_owned());
            args.push(format!("{r:02x}{g:02x}{b:02x}"));
        }
        args
    }
}

/// What each monitor shows: one spec per monitor name, and `*` for the rest.
pub struct Specs(pub Vec<Spec>);

impl Specs {
    pub fn from_patches(patches: &[Patch]) -> Specs {
        let mut specs = Specs(Vec::new());
        specs.apply(patches);
        specs
    }

    fn spec_mut(&mut self, name: &str) -> &mut Spec {
        let i = match self.0.iter().position(|s| s.output == name) {
            Some(i) => i,
            None => {
                self.0.push(Spec::new(name));
                self.0.len() - 1
            }
        };
        &mut self.0[i]
    }

    /// A patch with a monitor changes that monitor's spec (made if there is none). One without
    /// reaches `*` and every spec there is.
    pub fn apply(&mut self, patches: &[Patch]) {
        for patch in patches {
            match &patch.output {
                Some(name) => patch.apply(self.spec_mut(name)),
                None => {
                    self.spec_mut("*");
                    for spec in &mut self.0 {
                        patch.apply(spec);
                    }
                }
            }
        }
    }

    /// The spec named for the monitor, else the `*` one.
    pub fn for_output(&self, name: Option<&str>) -> Option<&Spec> {
        let named = name.and_then(|n| self.0.iter().find(|s| s.output == n));
        named.or_else(|| self.0.iter().find(|s| s.output == "*"))
    }

    pub fn image_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for path in self.0.iter().filter_map(|s| s.image.as_ref()) {
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
        paths
    }
}

pub enum Command {
    Run { patches: Vec<Patch>, daemon: bool },
    Set(Vec<Patch>),
    Help,
    Version,
}

enum Options {
    Patches(Vec<Patch>, bool),
    Help,
    Version,
}

pub fn parse_color(s: &str) -> Result<[u8; 3], String> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    let bad = || format!("colour {s:?} is not RRGGBB");
    if hex.len() != 6 || !hex.is_ascii() {
        return Err(bad());
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
    Ok([byte(0)?, byte(2)?, byte(4)?])
}

fn value(
    inline: Option<String>,
    rest: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, String> {
    inline
        .or_else(|| rest.next())
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn options(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mut patches: Vec<Patch> = Vec::new();
    let mut cur: Option<Patch> = None;
    let mut daemon = false;
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(Options::Help),
            "-V" | "--version" => return Ok(Options::Version),
            "-d" | "--daemon" if inline.is_none() => daemon = true,
            "-o" | "--output" => {
                let name = value(inline, &mut args, &flag)?;
                patches.extend(cur.take());
                cur = Some(Patch {
                    output: Some(name),
                    ..Patch::default()
                });
            }
            "-i" | "--image" => {
                let v = value(inline, &mut args, &flag)?;
                let image = if v == "none" {
                    None
                } else {
                    Some(PathBuf::from(v))
                };
                cur.get_or_insert_with(Patch::default).image = Some(image);
            }
            "-m" | "--mode" => {
                let v = value(inline, &mut args, &flag)?;
                let mode = Mode::parse(&v).ok_or_else(|| {
                    format!("unknown mode {v:?} (fill, fit, stretch, center, tile)")
                })?;
                cur.get_or_insert_with(Patch::default).mode = Some(mode);
            }
            "-c" | "--color" => {
                let v = value(inline, &mut args, &flag)?;
                cur.get_or_insert_with(Patch::default).color = Some(parse_color(&v)?);
            }
            _ => return Err(format!("unknown option {arg:?}")),
        }
    }
    patches.extend(cur);
    Ok(Options::Patches(patches, daemon))
}

const NOT_FOR_SET: &str = "-d, -h and -V are not for set";

fn non_empty_set(patches: Vec<Patch>) -> Result<Vec<Patch>, String> {
    if patches.iter().all(Patch::is_empty) {
        return Err(
            "nothing to change: give an image (-i), a mode (-m) or a colour (-c)".to_owned(),
        );
    }
    Ok(patches)
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut args: Vec<String> = args.into_iter().collect();
    if args.first().is_some_and(|a| a.as_str() == "set") {
        args.remove(0);
        return Ok(match options(args)? {
            Options::Patches(_, true) => return Err(NOT_FOR_SET.to_owned()),
            Options::Patches(patches, false) => Command::Set(non_empty_set(patches)?),
            Options::Help => Command::Help,
            Options::Version => Command::Version,
        });
    }
    Ok(match options(args)? {
        Options::Patches(patches, _) if patches.is_empty() => {
            return Err("nothing to show: give an image (-i) or a colour (-c)".to_owned());
        }
        Options::Patches(patches, daemon) => Command::Run { patches, daemon },
        Options::Help => Command::Help,
        Options::Version => Command::Version,
    })
}

/// The arguments a running jfbg got from `jfbg set`.
pub fn parse_set(args: Vec<String>) -> Result<Vec<Patch>, String> {
    match options(args)? {
        Options::Patches(_, true) => Err(NOT_FOR_SET.to_owned()),
        Options::Patches(patches, false) => non_empty_set(patches),
        Options::Help | Options::Version => Err(NOT_FOR_SET.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn patches(line: &str) -> Vec<Patch> {
        match parse(words(line)) {
            Ok(Command::Run { patches, .. }) => patches,
            _ => panic!("{line:?} did not parse to a run"),
        }
    }

    fn daemon(line: &str) -> bool {
        match parse(words(line)) {
            Ok(Command::Run { daemon, .. }) => daemon,
            _ => panic!("{line:?} did not parse to a run"),
        }
    }

    fn run(line: &str) -> Specs {
        Specs::from_patches(&patches(line))
    }

    fn set(line: &str) -> Vec<Patch> {
        match parse(words(&format!("set {line}"))) {
            Ok(Command::Set(p)) => p,
            _ => panic!("{line:?} did not parse to a set"),
        }
    }

    fn err(line: &str) -> String {
        match parse(words(line)) {
            Err(e) => e,
            _ => panic!("{line:?} parsed"),
        }
    }

    fn path(s: &str) -> Option<PathBuf> {
        Some(PathBuf::from(s))
    }

    #[test]
    fn options_before_any_output_are_for_all() {
        let specs = run("-i a.png");
        assert_eq!(specs.0.len(), 1);
        assert_eq!(specs.0[0].output, "*");
        assert_eq!(specs.0[0].image, path("a.png"));
        assert_eq!(specs.0[0].mode, Mode::Fill);
    }

    #[test]
    fn a_named_output_beats_the_star() {
        let specs = run("-i a.png -o DP-1 -i b.png -m fit");
        let dp1 = specs.for_output(Some("DP-1")).unwrap();
        assert_eq!(dp1.image, path("b.png"));
        assert_eq!(dp1.mode, Mode::Fit);
        assert_eq!(
            specs.for_output(Some("HDMI-A-1")).unwrap().image,
            path("a.png")
        );
        assert_eq!(specs.for_output(None).unwrap().image, path("a.png"));
    }

    #[test]
    fn no_star_leaves_other_monitors_alone() {
        let specs = run("-o DP-1 -c 102030");
        assert_eq!(
            specs.for_output(Some("DP-1")).unwrap().color,
            [0x10, 0x20, 0x30]
        );
        assert!(specs.for_output(Some("HDMI-A-1")).is_none());
        assert!(specs.for_output(None).is_none());
    }

    #[test]
    fn long_options_take_an_equals() {
        let specs = run("--image=a.png --mode=tile");
        assert_eq!(specs.0[0].mode, Mode::Tile);
        assert_eq!(specs.0[0].image, path("a.png"));
    }

    #[test]
    fn image_paths_are_listed_once() {
        let specs = run("-i a.png -o DP-1 -i a.png -o DP-2 -i b.png");
        assert_eq!(
            specs.image_paths(),
            vec![PathBuf::from("a.png"), PathBuf::from("b.png")]
        );
    }

    #[test]
    fn colours() {
        assert_eq!(parse_color("#ff8000"), Ok([255, 128, 0]));
        assert_eq!(parse_color("000000"), Ok([0, 0, 0]));
        assert!(parse_color("ff80").is_err());
        assert!(parse_color("gg0000").is_err());
        assert!(parse_color("é12345").is_err());
    }

    #[test]
    fn mistakes_are_named() {
        assert!(err("-m cover").contains("unknown mode"));
        assert!(err("-i").contains("needs a value"));
        assert!(err("--wat").contains("unknown option"));
        assert!(err("").contains("nothing to show"));
        assert!(err("set").contains("nothing to change"));
        assert!(err("set -o DP-1").contains("nothing to change"));
        assert!(err("set -m cover").contains("unknown mode"));
    }

    #[test]
    fn daemon_is_a_flag_anywhere() {
        assert!(!daemon("-i a.png"));
        assert!(daemon("--daemon -i a.png"));
        assert!(daemon("-i a.png -o DP-1 -c 000000 -d"));
        assert!(err("--daemon").contains("nothing to show"));
        assert!(err("set -d -i a.png").contains("not for set"));
    }

    #[test]
    fn set_changes_only_what_is_given() {
        let mut specs = run("-i a.png -m fit -c 102030");
        specs.apply(&set("-m fill"));
        let star = specs.for_output(None).unwrap();
        assert_eq!(star.image, path("a.png"));
        assert_eq!(star.mode, Mode::Fill);
        assert_eq!(star.color, [0x10, 0x20, 0x30]);
    }

    #[test]
    fn set_without_output_reaches_every_monitor() {
        let mut specs = run("-i a.png -o DP-1 -i b.png");
        specs.apply(&set("-i c.png"));
        assert_eq!(specs.for_output(None).unwrap().image, path("c.png"));
        assert_eq!(specs.for_output(Some("DP-1")).unwrap().image, path("c.png"));
    }

    #[test]
    fn set_with_output_reaches_that_one() {
        let mut specs = run("-i a.png -o DP-1 -i b.png");
        specs.apply(&set("-o DP-1 -m tile"));
        assert_eq!(specs.for_output(None).unwrap().mode, Mode::Fill);
        assert_eq!(specs.for_output(Some("DP-1")).unwrap().mode, Mode::Tile);
        assert_eq!(specs.for_output(Some("DP-1")).unwrap().image, path("b.png"));
    }

    #[test]
    fn set_none_takes_the_image_away() {
        let mut specs = run("-i a.png -c 102030");
        specs.apply(&set("-i none"));
        let star = specs.for_output(None).unwrap();
        assert_eq!(star.image, None);
        assert_eq!(star.color, [0x10, 0x20, 0x30]);
    }

    #[test]
    fn set_can_add_a_monitor() {
        let mut specs = run("-o DP-1 -c 000000");
        assert!(specs.for_output(Some("DP-2")).is_none());
        specs.apply(&set("-o DP-2 -i a.png"));
        assert_eq!(specs.for_output(Some("DP-2")).unwrap().image, path("a.png"));
    }

    #[test]
    fn set_arguments_parse_back_to_the_same_patches() {
        let sent =
            set("-i /x/a.png -m stretch -o DP-1 -i /x/b.png -m fit -c 0a0b0c -o DP-2 -i none");
        let args: Vec<String> = sent.iter().flat_map(Patch::to_args).collect();
        assert_eq!(parse_set(args).unwrap(), sent);
    }
}
