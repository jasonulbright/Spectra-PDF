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


@pytest.mark.parametrize("ch", ["\x7f", "\x85", "\x9f", "​", "﻿", "­"])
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


def test_the_joiners_that_spell_persian_and_indic_words_stay():
    # U+200C and U+200D shape the letters beside them and reorder nothing.
    persian = "\u0645\u06cc\u200c\u062e\u0648\u0627\u0647\u0645.pdf"
    assert safe_file_name(persian) == persian
    assert safe_file_name("\u0915\u094d\u200d\u0937.pdf") == "\u0915\u094d\u200d\u0937.pdf"
