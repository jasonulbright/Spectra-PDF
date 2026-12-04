"""Small runtime capability checks used before committing an update trial."""


def verify_pdf_engine() -> dict:
    """Load pikepdf's native core and exercise a minimal document operation."""
    import pikepdf

    pdf = pikepdf.Pdf.new()
    try:
        pdf.add_blank_page(page_size=(3, 3))
        return {"ready": True}
    finally:
        pdf.close()


if __name__ == "__main__":
    verify_pdf_engine()
