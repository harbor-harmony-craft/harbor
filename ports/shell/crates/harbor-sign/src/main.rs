//! Command-line tool for generating P-256 keys/CSRs and signing HarmonyOS HAPs.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use harbor_sign::{
    SignOptions, extract_profile_json, generate_p256_key_and_csr, parse_profile_info, sign_hap_file,
};

const DEFAULT_SUBJECT: &str = "C=CN,O=HDA,OU=Debug,CN=Harmony Debug Assistant";

fn usage() -> ! {
    eprintln!(
        "usage:\n  \
         harbor-sign keygen --key <key.pem> --csr <cert.csr> [--subject <dn>]\n  \
         harbor-sign sign --in <in.hap> --out <out.hap> --key <key.pem> --cert <cert.pem> --profile <profile.p7b> [--no-code-sign]\n  \
         harbor-sign inspect-profile --profile <profile.p7b>"
    );
    process::exit(2);
}

fn next_arg(args: &mut impl Iterator<Item = String>, flag: &str) -> String {
    args.next().unwrap_or_else(|| {
        eprintln!("missing value for {flag}");
        usage();
    })
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        usage();
    };

    match cmd.as_str() {
        "keygen" => {
            let mut key_path: Option<PathBuf> = None;
            let mut csr_path: Option<PathBuf> = None;
            let mut subject = DEFAULT_SUBJECT.to_string();
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--key" => key_path = Some(PathBuf::from(next_arg(&mut args, "--key"))),
                    "--csr" => csr_path = Some(PathBuf::from(next_arg(&mut args, "--csr"))),
                    "--subject" => subject = next_arg(&mut args, "--subject"),
                    _ => usage(),
                }
            }
            let key_path = key_path.unwrap_or_else(|| usage());
            let csr_path = csr_path.unwrap_or_else(|| usage());
            let (key_pem, csr_pem) = generate_p256_key_and_csr(&subject).unwrap_or_else(|e| {
                eprintln!("keygen failed: {e}");
                process::exit(1);
            });
            fs::write(&key_path, key_pem).expect("write private key");
            fs::write(&csr_path, csr_pem).expect("write CSR");
            println!("wrote {} and {}", key_path.display(), csr_path.display());
        }
        "sign" => {
            let mut in_path: Option<PathBuf> = None;
            let mut out_path: Option<PathBuf> = None;
            let mut key_path: Option<PathBuf> = None;
            let mut cert_path: Option<PathBuf> = None;
            let mut profile_path: Option<PathBuf> = None;
            let mut sign_code = true;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--in" => in_path = Some(PathBuf::from(next_arg(&mut args, "--in"))),
                    "--out" => out_path = Some(PathBuf::from(next_arg(&mut args, "--out"))),
                    "--key" => key_path = Some(PathBuf::from(next_arg(&mut args, "--key"))),
                    "--cert" => cert_path = Some(PathBuf::from(next_arg(&mut args, "--cert"))),
                    "--profile" => profile_path = Some(PathBuf::from(next_arg(&mut args, "--profile"))),
                    "--no-code-sign" => sign_code = false,
                    _ => usage(),
                }
            }
            let in_path = in_path.unwrap_or_else(|| usage());
            let out_path = out_path.unwrap_or_else(|| usage());
            let key_pem = fs::read_to_string(key_path.unwrap_or_else(|| usage())).expect("read key");
            let cert_pem = fs::read_to_string(cert_path.unwrap_or_else(|| usage())).expect("read cert");
            let profile_bytes = fs::read(profile_path.unwrap_or_else(|| usage())).expect("read profile");
            let opts = SignOptions {
                key_pem: &key_pem,
                cert_pem: &cert_pem,
                profile_bytes: &profile_bytes,
                sign_code,
            };
            sign_hap_file(&in_path, &out_path, &opts).unwrap_or_else(|e| {
                eprintln!("sign failed: {e}");
                process::exit(1);
            });
            println!("signed {}", out_path.display());
        }
        "inspect-profile" => {
            let mut profile_path: Option<PathBuf> = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--profile" => profile_path = Some(PathBuf::from(next_arg(&mut args, "--profile"))),
                    _ => usage(),
                }
            }
            let bytes = fs::read(profile_path.unwrap_or_else(|| usage())).expect("read profile");
            let json = extract_profile_json(&bytes).unwrap_or_else(|e| {
                eprintln!("inspect failed: {e}");
                process::exit(1);
            });
            let info = parse_profile_info(&json).unwrap_or_else(|e| {
                eprintln!("parse failed: {e}");
                process::exit(1);
            });
            println!("{info:#?}");
        }
        _ => usage(),
    }
}
