#!/usr/bin/env python3
"""Reject skipped tests in a fresh pytest JUnit report, allowing xfails."""

import sys
import xml.etree.ElementTree as ET


def main(path: str) -> int:
    try:
        root = ET.parse(path).getroot()
        suites = [root] if root.tag == "testsuite" else list(root)
        if root.tag not in {"testsuite", "testsuites"} or not suites:
            raise ValueError("missing test suite")
        for suite in suites:
            if suite.tag != "testsuite":
                raise ValueError("invalid test suite")
            cases = suite.findall("./testcase")
            if not cases or int(suite.attrib["tests"]) != len(cases):
                raise ValueError("inconsistent test count")
            skipped = suite.findall("./testcase/skipped")
            if int(suite.attrib["skipped"]) != len(skipped):
                raise ValueError("inconsistent skip count")
            if any(item.get("type") != "pytest.xfail" for item in skipped):
                print("A required test was skipped", file=sys.stderr)
                return 1
    except (OSError, ET.ParseError, KeyError, ValueError) as exc:
        print(f"Cannot verify pytest result: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
