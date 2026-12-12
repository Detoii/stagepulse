"""Generate redistributable notices from the locked StagePulse dependency graph."""

import argparse
import json
import subprocess
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {"linux": "x86_64-unknown-linux-gnu", "windows": "x86_64-pc-windows-msvc"}
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def dependencies(target):
    # tree selects the binary's normal edges and features. metadata locates the
    # corresponding sources, including when CARGO_HOME is outside the default.
    def cargo(command, *args):
        return subprocess.check_output(
            ["cargo", command, "--locked", *args], cwd=ROOT, encoding="utf-8"
        )

    metadata = json.loads(cargo("metadata", "--format-version=1", "--filter-platform", target))
    packages = {}
    for package in metadata["packages"]:
        key = (package["name"], package["version"])
        if key in packages:
            raise ValueError(f"Ambiguous package sources for {key}")
        packages[key] = package

    tree = cargo(
        "tree",
        "-p",
        "stagepulse",
        "--target",
        target,
        "-e",
        "normal",
        "--prefix",
        "none",
        "--format",
        "{p}",
        "--color",
        "never",
    )
    for key in sorted({tuple(line.split()[:2]) for line in tree.splitlines()}):
        name, version = key
        package = packages[name, version.removeprefix("v")]
        if package["id"] in metadata["workspace_members"]:
            continue
        if package["source"] != REGISTRY:
            raise ValueError(f"Review source and license for {name} {version}")
        yield package


def read(path):
    text = path.read_text(encoding="utf-8-sig").strip()
    if not text:
        raise ValueError(f"Empty notice: {path}")
    return text


def notices(package, platform, apache):
    name, version = package["name"], package["version"]
    directory = Path(package["manifest_path"]).parent
    license_id = package["license"]
    files = sorted(
        p
        for p in directory.iterdir()
        if p.is_file()
        and p.name.lower().startswith(
            ("license", "licence", "copying", "copyright", "notice", "unlicense")
        )
    )
    # self_cell offers Apache-2.0 as an alternative to GPL-2.0-only.
    texts = [read(p) for p in files if (name, p.name) != ("self_cell", "LICENSE-GPLv2")]
    if (name, version) == ("cookie-factory", "0.3.3"):
        # Omitted from the crate. Upstream LICENSES/MIT.txt at .cargo_vcs_info.json:
        # https://github.com/rust-bakery/cookie-factory/blob/d36b805dbd7dd65f2df947235c5bcc573afe2c76/LICENSES/MIT.txt
        texts.append(read(ROOT / "packaging/licenses/cookie-factory-0.3.3-MIT.txt"))

    alternatives = (license_id or "").replace("/", " OR ").split(" OR ")
    if license_id == "MPL-2.0":
        if not any("Mozilla Public License Version 2.0" in t for t in texts):
            raise ValueError(f"Missing MPL text for {name}")
    elif license_id == "(MIT OR Apache-2.0) AND Unicode-3.0":
        if directory / "LICENSE-UNICODE" not in files:
            raise ValueError(f"Missing Unicode notice for {name}")
    elif name == "epaint_default_fonts":
        if (
            version != "0.37.0"
            or license_id != "(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0"
        ):
            raise ValueError(f"Review embedded fonts for {name} {version}")
        fonts = directory / "fonts"
        texts.extend(
            [
                "Hack Regular\n" + read(fonts / "Hack-Regular.txt"),
                "Ubuntu Light\nCopyright 2011 Canonical Ltd.\n" + read(fonts / "UFL.txt"),
                "egui-icons (subset of emoji-icon-font)\n"
                + read(fonts / "emoji-icon-font-mit-license.txt"),
                "Optional Noto Emoji\nCopyright 2013 Google Inc. All Rights Reserved.\n"
                + read(fonts / "OFL.txt"),
            ]
        )
    elif license_id == "Apache-2.0 AND MIT" and name == "dpi":
        if directory / "LICENSE-LIBM-MIT" not in files:
            raise ValueError("Missing dpi libm notice")
    elif license_id in {"MIT", "Unlicense OR MIT"}:
        if not any("permission is hereby granted" in t.lower() for t in texts):
            raise ValueError(f"Missing MIT license for {name}")
    elif license_id in {"ISC", "Unlicense", "Zlib"}:
        if not any(p.name.lower().startswith(("license", "unlicense")) for p in files):
            raise ValueError(f"Missing license for {name}")
    elif "Apache-2.0" not in alternatives or " AND " in license_id:
        raise ValueError(f"Review license for {name} {version}: {license_id}")

    # Some Apache-licensed packages (including egui) omit the standard text.
    if "Apache-2.0" in license_id and not any(
        "Apache License" in t and "END OF TERMS AND CONDITIONS" in t for t in texts
    ):
        texts.append(apache)

    extras = {
        "regex-syntax": "src/unicode_tables/LICENSE-UNICODE",
        "tracing-core": "src/spin/LICENSE",
        "wayland-protocols": "protocols/COPYING",
    }
    if platform == "linux":
        extras["hidapi"] = "etc/hidapi/LICENSE-bsd.txt"
    if name in extras:
        texts.append(read(directory / extras[name]))
    if name.startswith("wayland-protocols"):
        for path in sorted(directory.rglob("*.xml")):
            copyright_text = ET.parse(path).findtext("copyright")
            if copyright_text:
                texts.append(path.name + "\n" + copyright_text.strip())
        if name == "wayland-protocols-plasma":
            texts.extend(
                read(p)
                for p in sorted((directory / "plasma-wayland-protocols/LICENSES").glob("*.txt"))
            )
    return texts


def generate(platform):
    packages = list(dependencies(TARGETS[platform]))
    winit = next(p for p in packages if p["name"] == "winit")
    apache = read(Path(winit["manifest_path"]).parent / "LICENSE")
    if "END OF TERMS AND CONDITIONS" not in apache:
        raise ValueError("Missing standard Apache 2.0 license")

    lines = [
        "StagePulse third-party notices",
        TARGETS[platform],
        "",
        "The inventory covers normal Cargo dependencies and may include optional",
        "components. Numbers refer to the texts below. For alternative licenses",
        "we use Apache-2.0 where offered, otherwise MIT. Additional requirements",
        "joined by AND also apply. Linux HIDAPI C code uses its BSD option.",
        "",
    ]
    numbers = {}
    for package in packages:
        name, version = package["name"], package["version"]
        texts = notices(package, platform, apache)
        refs = sorted({numbers.setdefault(text, len(numbers) + 1) for text in texts})
        if not refs:
            raise ValueError(f"No notices for {name} {version}")
        lines.append(f"{name} {version}  |  {package['license']}  |  {refs}")
        if package["license"] == "MPL-2.0":
            lines.append("  Download the unmodified MPL-2.0 source archive at")
            lines.append(f"  https://crates.io/api/v1/crates/{name}/{version}/download")
    for text, number in numbers.items():
        lines.extend(["", f"[{number}] " + "=" * 68, "", text])
    output = ROOT / "target" / platform / "THIRD-PARTY-NOTICES.txt"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(("\n".join(lines) + "\n").encode("utf-8"))
    print(f"Wrote {output} ({len(packages)} packages)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=TARGETS)
    generate(parser.parse_args().platform)
