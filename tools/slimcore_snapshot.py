#!/usr/bin/env python3
"""Collect scoped Zword evidence and compare two SlimCore builds."""
import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
PROFILE_FILE = ROOT / "docs" / "slimcore-baseline.json"


def run_zword(executable, store, command, artifact, *options):
    args = [
        executable, command, str(artifact), *options, "--store", str(store),
        "--detail", "full", "--budget-ms", "60000",
    ]
    result = subprocess.run(args, capture_output=True, text=True, check=False, timeout=100)
    try:
        reply = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        details = result.stderr.strip()
        raise RuntimeError(f"Zword {command} did not return JSON: {details}") from error
    return reply


def inspect_function(executable, store, artifact, *, export=None, entry=None):
    selector = ("--export", export) if export else (entry,)
    reply = run_zword(executable, store, "decompile", artifact, *selector, "--evidence")
    # Restrict the comparison to observed JSON strings. Arbitrary decompiler text,
    # scratch registers, and recovered types change independently of the wire ABI.
    json_paths = sorted({
        match
        for line in reply.get("lines", [])
        for match in re.findall(r'"(/[A-Za-z0-9_/-]+)"', line["text"])
    })
    return {
        "status": reply.get("status", "unknown"),
        "entry": reply.get("address"),
        "complete_text": reply.get("complete_text", False),
        "artifact_id": reply.get("decompilation", {}).get("artifact_id"),
        "json_paths_observed": json_paths,
    }


def inspect_literal(executable, store, artifact, probe):
    reply = run_zword(
        executable, store, "find-string", artifact, probe["text"],
        "--exact", "--limit", "32", "--max-references", "32",
    )
    strings = []
    for item in reply.get("strings", []):
        if item.get("text") != probe["text"] or item.get("text_truncated", False):
            continue
        strings.append({
            "address": item.get("address"),
            "file_offset": item.get("file_offset"),
            "encoding": item.get("encoding"),
            "references_state": item.get("references_state"),
            "references_truncated": item.get("references_truncated", False),
            "functions": sorted({
                function["address"] for function in item.get("functions", [])
            }),
        })
    result = {
        "status": reply.get("status", "unknown"),
        "string_index_id": reply.get("string_index_id"),
        "next_offset": reply.get("next_offset"),
        "matches": strings,
    }
    if probe.get("inspect_unique_function"):
        entries = sorted({entry for item in strings for entry in item["functions"]})
        result["unique_function"] = (
            inspect_function(executable, store, artifact, entry=entries[0])
            if len(entries) == 1 and all(not item["references_truncated"] for item in strings)
            and result["next_offset"] is None
            else None
        )
    return result


def snapshot(args):
    profiles = json.loads(PROFILE_FILE.read_text())["artifacts"]
    profile = profiles[args.profile]
    artifact = args.artifact.resolve(strict=True)
    store = args.store.resolve()
    with artifact.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    version = subprocess.run(
        [args.zword, "--version"], capture_output=True, text=True, check=True, timeout=15,
    ).stdout.strip()
    return {
        "schema": 1,
        "profile": args.profile,
        "artifact": artifact.name,
        "sha256": digest,
        "matches_pinned_baseline": digest == profile["sha256"],
        "zword": version,
        "exports": {
            name: inspect_function(args.zword, store, artifact, export=name)
            for name in profile["exports"]
        },
        "literals": {
            probe["text"]: inspect_literal(args.zword, store, artifact, probe)
            for probe in profile["literals"]
        },
    }


def function_change(old, new):
    if new == old:
        return None
    if old is None or new is None:
        return {"old": old, "new": new}
    old_paths = set(old["json_paths_observed"])
    new_paths = set(new["json_paths_observed"])
    return {
        "old_entry": old["entry"], "new_entry": new["entry"],
        "old_status": old["status"], "new_status": new["status"],
        "old_artifact_id": old["artifact_id"], "new_artifact_id": new["artifact_id"],
        "old_complete_text": old["complete_text"], "new_complete_text": new["complete_text"],
        "json_paths_added_in_observation": sorted(new_paths - old_paths),
        "json_paths_removed_from_observation": sorted(old_paths - new_paths),
    }


def compare(args):
    old = json.loads(args.old.read_text())
    new = json.loads(args.new.read_text())
    if old["schema"] != 1 or new["schema"] != 1 or old["profile"] != new["profile"]:
        raise ValueError("compare requires snapshots using the same schema and profile")
    if old["zword"] != new["zword"]:
        raise ValueError("use the same Zword build for the baseline and candidate")
    if old["exports"].keys() != new["exports"].keys() or old["literals"].keys() != new["literals"].keys():
        raise ValueError("rerun baseline and candidate with the same probe list")
    return {
        "profile": old["profile"],
        "old_sha256": old["sha256"], "new_sha256": new["sha256"],
        "hash_changed": old["sha256"] != new["sha256"],
        "exports": {
            name: change for name, before in old["exports"].items()
            if (change := function_change(before, new["exports"][name])) is not None
        },
        "literals": {
            name: {
                "old_matches": before["matches"], "new_matches": after["matches"],
                "old_status": before["status"], "new_status": after["status"],
                "old_next_offset": before["next_offset"], "new_next_offset": after["next_offset"],
                "function": function_change(before.get("unique_function"), after.get("unique_function")),
            }
            for name, before in old["literals"].items()
            if (after := new["literals"][name]) != before
        },
        "scope": "Listed static probes only. Missing or partial evidence is unresolved; identical probes do not establish compatibility.",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    collect = commands.add_parser("snapshot")
    collect.add_argument("profile", choices=("avd-plugin", "windows-host", "engine"))
    collect.add_argument("artifact", type=Path)
    collect.add_argument("--zword", default="zword")
    collect.add_argument("--store", type=Path, required=True)
    collect.set_defaults(action=snapshot)
    diff = commands.add_parser("compare")
    diff.add_argument("old", type=Path)
    diff.add_argument("new", type=Path)
    diff.set_defaults(action=compare)
    args = parser.parse_args()
    try:
        result = args.action(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")
    print(json.dumps(result, ensure_ascii=False, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
