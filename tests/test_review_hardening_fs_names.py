"""Author-controlled names: invisible characters and Windows device names."""

import pytest

from engine.fs_names import safe_file_name


@pytest.mark.parametrize(
    "control",
    ["‎", "‏", "‪", "‫", "‬", "‭", "‮",
     "⁦", "⁧", "⁨", "⁩"],
)
def test_bidi_controls_are_removed(control):
    assert safe_file_name(f"invoice{control}fdp.exe") == "invoicefdp.exe"


@pytest.mark.parametrize("ch", ["\x7f", "\x85", "\x9f", "​", "‍", "﻿", "­"])
def test_other_control_and_format_characters_are_removed(ch):
    assert safe_file_name(f"a{ch}b.pdf") == "ab.pdf"


def test_a_name_of_only_format_characters_falls_back():
    assert safe_file_name("‮‏", "fallback") == "fallback"


@pytest.mark.parametrize(
    "raw,expected",
    [
        ("COM1.tar.gz", "COM1_.tar.gz"),
        ("lpt9.a.b.c", "lpt9_.a.b.c"),
        ("NUL.pdf", "NUL_.pdf"),
        ("CON .txt", "CON_.txt"),
        ("aux", "aux_"),
        ("COM10.tar.gz", "COM10.tar.gz"),
        ("CONSOLE.tar.gz", "CONSOLE.tar.gz"),
    ],
)
def test_the_device_name_before_the_first_dot_is_reserved(raw, expected):
    assert safe_file_name(raw) == expected
