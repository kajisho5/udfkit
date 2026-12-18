//! The command line: `udfkit dvd|bluray SRC IMAGE --label NAME [--udf-label
//! NAME] [--no-manifest] [--ecc]`, `udfkit verify IMAGE [--manifest PATH]
//! [--json]`, `udfkit info IMAGE`, `udfkit contract [--json]`.
//!
//! The arguments are read as Python's argparse reads them for the Python
//! command line (abbreviated options, `--opt=value`, the same usage and
//! error messages, exit status 2), and the output is the same.
//!
//! The Python command line has no date option: images are stamped with the
//! current time. To compare the two byte for byte, this one reads a fixed
//! date from the environment variable `UDFKIT_DATE` (ISO 8601, e.g.
//! `2026-10-10T14:04:59+00:00`) when it is set; the parity tests give the
//! Python writer the same date.

use std::io::Write;

use crate::date::Date;
use crate::error::{Error, Result};
use crate::pystr::{os_bytes, PyStr};
use crate::{bluray, contract, dvd, info, manifest};

const MAIN_USAGE: &str = "usage: udfkit [-h] [--version] {dvd,bluray,verify,info,contract} ...\n";

const MAIN_HELP: &str = "\
usage: udfkit [-h] [--version] {dvd,bluray,verify,info,contract} ...

Write DVD-Video and Blu-ray disc images (UDF) without external tools.

positional arguments:
  {dvd,bluray,verify,info,contract}
    dvd                 write an image of a folder with VIDEO_TS (and optional
                        AUDIO_TS, DVD-ROM files)
    bluray              write an image of a folder with BDMV (and optional
                        CERTIFICATE)
    verify              read an image back against its checksum manifest
    info                the volume names an image carries
    contract            print the machine-readable contract (JSON)

options:
  -h, --help            show this help message and exit
  --version             show program's version number and exit
";

const DVD_USAGE: &str = "\
usage: udfkit dvd [-h] --label LABEL [--udf-label UDF_LABEL] [--no-manifest]
                  [--ecc]
                  src image
";

const DVD_HELP: &str = "\
usage: udfkit dvd [-h] --label LABEL [--udf-label UDF_LABEL] [--no-manifest]
                  [--ecc]
                  src image

positional arguments:
  src                   a folder with VIDEO_TS (and optional AUDIO_TS, DVD-ROM
                        files)
  image                 the image file to write

options:
  -h, --help            show this help message and exit
  --label LABEL         volume label (A-Z, 0-9, _; 1-32)
  --udf-label UDF_LABEL
                        the UDF volume name in place of --label, which stays
                        the ISO 9660 one (any 1-32 printable characters,
                        Japanese too)
  --no-manifest         do not write IMAGE.sha256 and IMAGE.manifest.json
                        beside the image
  --ecc                 end the image on an ECC block (its sectors a multiple
                        of 16)
";

const BLURAY_USAGE: &str = "\
usage: udfkit bluray [-h] --label LABEL [--udf-label UDF_LABEL]
                     [--no-manifest]
                     src image
";

const BLURAY_HELP: &str = "\
usage: udfkit bluray [-h] --label LABEL [--udf-label UDF_LABEL]
                     [--no-manifest]
                     src image

positional arguments:
  src                   a folder with BDMV (and optional CERTIFICATE)
  image                 the image file to write

options:
  -h, --help            show this help message and exit
  --label LABEL         volume label (A-Z, 0-9, _; 1-32)
  --udf-label UDF_LABEL
                        the UDF volume name in place of --label, which stays
                        the ISO 9660 one (any 1-32 printable characters,
                        Japanese too)
  --no-manifest         do not write IMAGE.sha256 and IMAGE.manifest.json
                        beside the image
";

const VERIFY_USAGE: &str = "usage: udfkit verify [-h] [--manifest MANIFEST] [--json] image\n";

const VERIFY_HELP: &str = "\
usage: udfkit verify [-h] [--manifest MANIFEST] [--json] image

positional arguments:
  image

options:
  -h, --help           show this help message and exit
  --manifest MANIFEST  the manifest (default: IMAGE.manifest.json)
  --json               print the result as JSON
";

const INFO_USAGE: &str = "usage: udfkit info [-h] image\n";

const INFO_HELP: &str = "\
usage: udfkit info [-h] image

positional arguments:
  image

options:
  -h, --help  show this help message and exit
";

const CONTRACT_USAGE: &str = "usage: udfkit contract [-h] [--json]\n";

const CONTRACT_HELP: &str = "\
usage: udfkit contract [-h] [--json]

options:
  -h, --help  show this help message and exit
  --json      accepted; the output is always JSON
";

const COMMANDS: [&str; 5] = ["dvd", "bluray", "verify", "info", "contract"];

/// An option of a parser: its long name and whether it takes a value.
struct Opt {
    name: &'static str,
    value: bool,
    required: bool,
}

struct Parser {
    prog: &'static str,
    usage: &'static str,
    help: &'static str,
    opts: Vec<Opt>,
    positionals: Vec<&'static str>,
}

/// How the parse ends early: print to stdout (help, version) and exit 0, or
/// print usage and an error to stderr and exit 2.
enum Exit {
    Out(String),
    Usage(&'static str, &'static str, String),
}

enum Kind {
    Help(Option<PyStr>),
    Opt(usize, Option<PyStr>),
    Positional,
    Unknown,
}

fn to_s(s: &PyStr) -> String {
    s.to_string()
}

impl Parser {
    fn names(&self) -> Vec<&'static str> {
        let mut v = vec!["-h", "--help"];
        v.extend(self.opts.iter().map(|o| o.name));
        v
    }

    fn kind_of(&self, name: &str, explicit: Option<PyStr>) -> Kind {
        if name == "-h" || name == "--help" {
            Kind::Help(explicit)
        } else {
            Kind::Opt(self.opts.iter().position(|o| o.name == name).unwrap(), explicit)
        }
    }

    /// argparse's `_parse_optional`: what an argument is.
    fn classify(&self, a: &PyStr) -> std::result::Result<Kind, Exit> {
        let s = a.to_string_lossy();
        if !s.starts_with('-') {
            return Ok(Kind::Positional);
        }
        if self.names().contains(&s.as_str()) {
            return Ok(self.kind_of(&s, None));
        }
        if s.len() == 1 {
            return Ok(Kind::Positional);
        }
        if let Some((opt, val)) = s.split_once('=') {
            if self.names().contains(&opt) {
                let v = PyStr(a.0[opt.chars().count() + 1..].to_vec());
                let _ = val;
                return Ok(self.kind_of(opt, Some(v)));
            }
        }
        // abbreviations
        let mut matches: Vec<(&'static str, Option<PyStr>)> = Vec::new();
        if s.starts_with("--") {
            let (prefix, explicit) = match s.split_once('=') {
                Some((p, _)) => (p.to_string(), Some(PyStr(a.0[p.chars().count() + 1..].to_vec()))),
                None => (s.clone(), None),
            };
            for n in self.names() {
                if n.starts_with(&prefix) {
                    matches.push((n, explicit.clone()));
                }
            }
        } else {
            let short: String = s.chars().take(2).collect();
            for n in self.names() {
                if n == short {
                    // "-hx": argparse takes -h and then tries "-x" as another
                    // single-dash flag (none exists: it becomes an unknown
                    // argument), so the help is shown; "-h-x" is an error.
                    if n == "-h" && a.0[2] != '-' as u32 {
                        return Ok(Kind::Help(None));
                    }
                    matches.push((n, Some(PyStr(a.0[2..].to_vec()))));
                } else if n.starts_with(&s) {
                    matches.push((n, None));
                }
            }
        }
        if matches.len() > 1 {
            let names: Vec<&str> = matches.iter().map(|m| m.0).collect();
            return Err(Exit::Usage(self.usage, self.prog,
                                   format!("ambiguous option: {s} could match {}", names.join(", "))));
        }
        if let Some((n, explicit)) = matches.pop() {
            return Ok(self.kind_of(n, explicit));
        }
        let neg = {
            let body = &s[1..];
            (!body.is_empty() && body.chars().all(|c| c.is_ascii_digit()))
                || body.split_once('.').is_some_and(|(a, b)| {
                    a.chars().all(|c| c.is_ascii_digit()) && !b.is_empty()
                        && b.chars().all(|c| c.is_ascii_digit())
                })
        };
        if neg || s.contains(' ') {
            return Ok(Kind::Positional);
        }
        Ok(Kind::Unknown)
    }

    fn error(&self, msg: String) -> Exit {
        Exit::Usage(self.usage, self.prog, msg)
    }

    /// Parse a subcommand's arguments: (option values by name, positionals);
    /// arguments it does not know go to `extras`.
    #[allow(clippy::type_complexity)]
    fn parse(&self, args: &[PyStr], extras: &mut Vec<PyStr>)
             -> std::result::Result<(Vec<Option<PyStr>>, Vec<PyStr>), Exit> {
        let mut values: Vec<Option<PyStr>> = vec![None; self.opts.len()];
        let mut positionals = Vec::new();
        let mut i = 0;
        let mut rest_positional = false;
        while i < args.len() {
            let a = &args[i];
            if !rest_positional && a.eq_str("--") {
                rest_positional = true;
                i += 1;
                continue;
            }
            let kind = if rest_positional { Kind::Positional } else { self.classify(a)? };
            match kind {
                Kind::Help(None) => return Err(Exit::Out(self.help.to_string())),
                Kind::Help(Some(v)) => {
                    return Err(self.error(format!("argument -h/--help: ignored explicit argument {}",
                                                  v.repr())))
                }
                Kind::Opt(k, explicit) => {
                    let o = &self.opts[k];
                    if o.value {
                        let v = match explicit {
                            Some(v) => v,
                            None => {
                                let next_ok = i + 1 < args.len()
                                    && !args[i + 1].eq_str("--")
                                    && matches!(self.classify(&args[i + 1])?, Kind::Positional);
                                if !next_ok {
                                    return Err(self.error(format!("argument {}: expected one argument",
                                                                  o.name)));
                                }
                                i += 1;
                                args[i].clone()
                            }
                        };
                        values[k] = Some(v);
                    } else {
                        if let Some(v) = explicit {
                            return Err(self.error(format!("argument {}: ignored explicit argument {}",
                                                          o.name, v.repr())));
                        }
                        values[k] = Some(PyStr::new());
                    }
                }
                Kind::Positional => {
                    if positionals.len() < self.positionals.len() {
                        positionals.push(a.clone());
                    } else {
                        extras.push(a.clone());
                    }
                }
                Kind::Unknown => extras.push(a.clone()),
            }
            i += 1;
        }
        let mut missing: Vec<&str> = self.positionals[positionals.len()..].to_vec();
        for (k, o) in self.opts.iter().enumerate() {
            if o.required && values[k].is_none() {
                missing.push(o.name);
            }
        }
        if !missing.is_empty() {
            return Err(self.error(format!("the following arguments are required: {}",
                                          missing.join(", "))));
        }
        Ok((values, positionals))
    }
}

fn sub_parser(command: &str) -> Parser {
    let write_opts = |ecc: bool| {
        let mut v = vec![
            Opt { name: "--label", value: true, required: true },
            Opt { name: "--udf-label", value: true, required: false },
            Opt { name: "--no-manifest", value: false, required: false },
        ];
        if ecc {
            v.push(Opt { name: "--ecc", value: false, required: false });
        }
        v
    };
    match command {
        "dvd" => Parser { prog: "udfkit dvd", usage: DVD_USAGE, help: DVD_HELP,
                          opts: write_opts(true), positionals: vec!["src", "image"] },
        "bluray" => Parser { prog: "udfkit bluray", usage: BLURAY_USAGE, help: BLURAY_HELP,
                             opts: write_opts(false), positionals: vec!["src", "image"] },
        "verify" => Parser {
            prog: "udfkit verify", usage: VERIFY_USAGE, help: VERIFY_HELP,
            opts: vec![Opt { name: "--manifest", value: true, required: false },
                       Opt { name: "--json", value: false, required: false }],
            positionals: vec!["image"],
        },
        "info" => Parser { prog: "udfkit info", usage: INFO_USAGE, help: INFO_HELP, opts: vec![],
                           positionals: vec!["image"] },
        _ => Parser { prog: "udfkit contract", usage: CONTRACT_USAGE, help: CONTRACT_HELP,
                      opts: vec![Opt { name: "--json", value: false, required: false }],
                      positionals: vec![] },
    }
}

/// The parsed command line.
pub struct Args {
    pub command: String,
    /// Option values by long name (flags hold an empty string).
    pub opts: Vec<(&'static str, Option<PyStr>)>,
    pub positionals: Vec<PyStr>,
}

impl Args {
    fn opt(&self, name: &str) -> Option<&PyStr> {
        self.opts.iter().find(|(n, _)| *n == name).and_then(|(_, v)| v.as_ref())
    }

    fn flag(&self, name: &str) -> bool {
        self.opt(name).is_some()
    }
}

fn parse_args(argv: &[PyStr]) -> std::result::Result<Args, Exit> {
    let main = Parser {
        prog: "udfkit", usage: MAIN_USAGE, help: MAIN_HELP,
        opts: vec![Opt { name: "--version", value: false, required: false }],
        positionals: vec!["command"],
    };
    let mut extras = Vec::new();
    let mut i = 0;
    let mut command = None;
    while i < argv.len() {
        let a = &argv[i];
        match main.classify(a)? {
            Kind::Help(None) => return Err(Exit::Out(MAIN_HELP.to_string())),
            Kind::Help(Some(v)) => {
                return Err(main.error(format!("argument -h/--help: ignored explicit argument {}",
                                              v.repr())))
            }
            Kind::Opt(_, Some(v)) => {
                return Err(main.error(format!("argument --version: ignored explicit argument {}",
                                              v.repr())))
            }
            Kind::Opt(_, None) => {
                return Err(Exit::Out(format!("udfkit {}\n", crate::VERSION)));
            }
            Kind::Unknown => extras.push(a.clone()),
            Kind::Positional => {
                command = Some(a.clone());
                break;
            }
        }
        i += 1;
    }
    let Some(command) = command else {
        return Err(main.error("the following arguments are required: command".into()));
    };
    let Some(name) = COMMANDS.iter().find(|c| command.eq_str(c)) else {
        let choices: Vec<String> = COMMANDS.iter().map(|c| format!("'{c}'")).collect();
        return Err(main.error(format!("argument command: invalid choice: {} (choose from {})",
                                      command.repr(), choices.join(", "))));
    };
    let sub = sub_parser(name);
    let mut sub_extras = Vec::new();
    let (values, positionals) = sub.parse(&argv[i + 1..], &mut sub_extras)?;
    extras.extend(sub_extras);
    if !extras.is_empty() {
        let shown: Vec<String> = extras.iter().map(to_s).collect();
        return Err(main.error(format!("unrecognized arguments: {}", shown.join(" "))));
    }
    Ok(Args {
        command: name.to_string(),
        opts: sub.opts.iter().map(|o| o.name).zip(values).collect(),
        positionals,
    })
}

/// Run the command line with these arguments (without the program name);
/// returns the exit status.
pub fn run(argv: &[PyStr], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(Exit::Out(text)) => {
            let _ = out.write_all(text.as_bytes());
            return 0;
        }
        Err(Exit::Usage(usage, prog, msg)) => {
            let _ = writeln!(err, "{usage}{prog}: error: {msg}");
            return 2;
        }
    };
    if args.command == "contract" {
        let _ = writeln!(out, "{}", contract::contract().dumps(true));
        return 0;
    }
    match command(&args, out, err) {
        Ok(code) => code,
        Err(Error::Udf(e)) => {
            let _ = writeln!(err, "udfkit: {}", e.message);
            if let Some(h) = e.hint {
                let _ = writeln!(err, "  {h}");
            }
            1
        }
        Err(Error::Uncaught(line)) => {
            let _ = writeln!(err, "{line}");
            1
        }
    }
}

fn fixed_date() -> Result<Option<Date>> {
    match std::env::var("UDFKIT_DATE") {
        Ok(s) if !s.is_empty() => match Date::parse(&s) {
            Some(d) => Ok(Some(d)),
            None => Err(Error::Uncaught(format!("ValueError: UDFKIT_DATE is not an ISO 8601 date: {s:?}"))),
        },
        _ => Ok(None),
    }
}

fn command(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let image = || args.positionals.last().unwrap().to_bytes();
    match args.command.as_str() {
        "info" => {
            let names = info::volume_names(&image())?;
            let _ = writeln!(out, "{}", names.to_json().dumps(false));
            Ok(0)
        }
        "verify" => verify(args, out, err),
        cmd => {
            let src = args.positionals[0].to_bytes();
            let label = args.opt("--label").unwrap();
            let udf_label = args.opt("--udf-label").cloned();
            let date = fixed_date()?;
            let (path, bytes, files, extents) = if cmd == "dvd" {
                let opts = dvd::Options { date, udf_label, ecc: args.flag("--ecc"),
                                          ..Default::default() };
                let s = dvd::write_image(&src, &image(), label, opts)?;
                (s.path, s.bytes, s.files, s.extents)
            } else {
                let opts = bluray::Options { date, udf_label, ..Default::default() };
                let s = bluray::write_image(&src, &image(), label, opts)?;
                (s.path, s.bytes, s.files, s.extents)
            };
            let made = if args.flag("--no-manifest") {
                vec![]
            } else {
                let (a, b) = manifest::write_manifest(&path.to_bytes(), &extents)?;
                vec![a, b]
            };
            let mut line = path.to_bytes();
            line.extend(format!(": {bytes} bytes, {files} files\n").into_bytes());
            for p in made {
                line.extend(p);
                line.extend_from_slice(b": written\n");
            }
            let _ = out.write_all(&line);
            Ok(0)
        }
    }
}

fn verify(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> Result<i32> {
    let image = args.positionals[0].to_bytes();
    let manifest_arg = args.opt("--manifest").map(PyStr::to_bytes);
    let r = manifest::verify(&image, manifest_arg.as_deref())?;
    if args.flag("--json") {
        let _ = writeln!(out, "{}", r.to_json().dumps(false));
    } else if r.ok {
        let mut line = r.image.to_bytes();
        line.extend(format!(": OK, sha256 {}, {} files match the manifest\n", r.sha256, r.files)
            .into_bytes());
        let _ = out.write_all(&line);
    }
    if r.ok {
        return Ok(0);
    }
    let name = &r.image;
    if r.bytes as i128 != r.expected_bytes {
        let _ = writeln!(err, "udfkit: {name} is {} bytes, the manifest says {}", r.bytes,
                         r.expected_bytes);
    }
    for path in &r.bad_files {
        let _ = writeln!(err, "udfkit: {name}: {path} does not match the manifest");
    }
    if r.outside_files {
        let _ = writeln!(err, "udfkit: {name}: the damage is outside every file (file system \
                               structures or padding)");
    }
    if r.sha256_file == Some(false) {
        let _ = writeln!(err, "udfkit: {} does not agree with the manifest",
                         PyStr::from_bytes(&manifest::sha256_path(&name.to_bytes())));
    }
    let _ = writeln!(err, "  write the image again from its source folder, or copy it again");
    Ok(1)
}

/// The `udfkit` program: the process's arguments, stdout and stderr.
pub fn main() -> i32 {
    let argv: Vec<PyStr> = std::env::args_os().skip(1).map(|a| PyStr::from_bytes(&os_bytes(&a)))
        .collect();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    let code = run(&argv, &mut out, &mut err);
    let _ = out.flush();
    code
}

