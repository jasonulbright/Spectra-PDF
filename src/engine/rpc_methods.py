"""Lazy JSON-RPC handler imports for fast interactive-engine startup."""

import os
import sys
from functools import lru_cache
from importlib import import_module

HANDLER_MODULES = {
    'engine.merge': {
        'merge': 'merge',
    },
    'engine.split': {
        'split': 'split',
        'split_plan': 'plan_split',
    },
    'engine.rotate': {
        'rotate': 'rotate',
    },
    'engine.delete': {
        'delete': 'delete',
    },
    'engine.compress': {
        'compress': 'compress',
    },
    'engine.grayscale': {
        'grayscale': 'grayscale',
    },
    'engine.prepress': {
        'convert_cmyk': 'convert_cmyk',
        'convert_pdfx': 'convert_pdfx',
    },
    'engine.optimize': {
        'optimize': 'optimize',
    },
    'engine.pdfa': {
        'convert_pdfa': 'convert_pdfa',
    },
    'engine.encrypt': {
        'encrypt': 'encrypt',
        'grant_accessibility_permission': 'grant_accessibility_permission',
        'decrypt': 'decrypt',
    },
    'engine.pubkey_crypt': {
        'encrypt_pubkey': 'encrypt_with_certs',
        'decrypt_pubkey': 'decrypt_with_pfx',
        'open_pubkey_document': 'open_pubkey_document',
        'pubkey_reseal': 'pubkey_reseal',
        'pubkey_reattach': 'pubkey_reattach',
    },
    'engine.extract_text': {
        'extract_text': 'extract_text',
    },
    'engine.search_in_files': {
        'search_in_files': 'search_in_files',
    },
    'engine.search_regions': {
        'search_text_regions': 'search_text_regions',
    },
    'engine.headers': {
        'add_header_footer': 'add_header_footer',
    },
    'engine.page_boxes': {
        'set_page_boxes': 'set_page_boxes',
    },
    'engine.content_crop': {
        'content_crop': 'content_crop',
    },
    'engine.page_labels': {
        'get_page_labels': 'get_page_labels',
        'set_page_labels': 'set_page_labels',
    },
    'engine.xfdf': {
        'export_xfdf': 'export_xfdf',
        'import_xfdf': 'import_xfdf',
    },
    'engine.takeoff': {
        'export_count_summary': 'export_count_summary',
    },
    'engine.attachments': {
        'list_attachments': 'list_attachments',
        'add_attachment': 'add_attachment',
        'extract_attachment': 'extract_attachment',
        'remove_attachment': 'remove_attachment',
    },
    'engine.portfolio': {
        'get_portfolio': 'get_portfolio',
        'create_portfolio': 'create_portfolio',
        'make_portfolio': 'make_portfolio',
        'update_portfolio_member': 'update_portfolio_member',
        'extract_member_to_dir': 'extract_member_to_dir',
    },
    'engine.layers': {
        'list_layers': 'list_layers',
        'set_layer_visibility': 'set_layer_visibility',
    },
    'engine.accessibility': {
        'check_accessibility': 'check_accessibility',
    },
    'engine.accessibility_fixes': {
        'apply_accessibility_fixes': 'apply_accessibility_fixes',
    },
    'engine.annotations': {
        'list_annotations': 'list_annotations',
        'delete_all_annotations': 'delete_all_annotations',
    },
    'engine.comment_summary': {
        'list_comments': 'list_comments',
        'summarize_comments': 'summarize_comments',
    },
    'engine.preflight': {
        'preflight': 'preflight',
        'list_preflight_profiles': 'list_preflight_profiles',
        'validate_preflight_profile': 'validate_preflight_profile',
    },
    'engine.preflight_fixups': {
        'apply_preflight_fixups': 'apply_fixups',
    },
    'engine.preflight_sweep': {
        'run_preflight_sweep': 'run_preflight_sweep',
    },
    'engine.startup': {
        'verify_pdf_engine': 'verify_pdf_engine',
    },
    'engine.separations': {
        'list_inks': 'list_inks',
        'render_separations': 'render_separations',
        'composite_separations': 'composite_separations',
        'list_simulation_profiles': 'list_simulation_profiles',
    },
    'engine.object_inspector': {
        'inspect_point': 'inspect_point',
    },
    'engine.ink_manager': {
        'alias_ink': 'alias_ink',
        'compare_ink_transforms': 'compare_tint_transforms',
        'spot_to_process': 'spot_to_process',
        'ink_settings_defaults': 'ink_settings_defaults',
    },
    'engine.printer_marks': {
        'add_printer_marks': 'add_printer_marks',
        'remove_printer_marks': 'remove_printer_marks',
        'list_printer_marks': 'list_printer_marks',
    },
    'engine.hairlines': {
        'list_hairlines': 'list_hairlines',
        'fix_hairlines': 'fix_hairlines',
    },
    'engine.flattener': {
        'list_transparency': 'list_transparency',
        'flatten_transparency': 'flatten_transparency',
    },
    'engine.outlines': {
        'list_outlines': 'list_outlines',
    },
    'engine.trapping': {
        'trap_preset_defaults': 'trap_preset_defaults',
        'validate_trap_preset': 'validate_trap_preset',
        'assign_trap_presets': 'assign_presets',
        'list_trap_presets': 'list_trap_presets',
        'emit_trapping_setup': 'emit_trapping_setup',
        'export_postscript': 'export_postscript',
    },
    'engine.struct_tree': {
        'get_struct_tree': 'get_struct_tree',
        'set_struct_props': 'set_struct_props',
        'move_struct_node': 'move_struct_node',
        'delete_struct_node': 'delete_struct_node',
        'add_struct_node': 'add_struct_node',
    },
    'engine.struct_fix': {
        'set_table_headers': 'set_table_headers',
    },
    'engine.tag_content': {
        'tag_page_content': 'tag_page_content',
    },
    'engine.links': {
        'list_links': 'list_links',
        'set_link_url': 'set_link_url',
        'set_link_target': 'set_link_target',
        'set_link_appearance': 'set_link_appearance',
        'set_link_rect': 'set_link_rect',
        'list_named_destinations': 'list_named_destinations',
        'delete_link': 'delete_link',
        'add_links': 'add_links',
        'find_url_links': 'find_url_links',
        'create_links_from_urls': 'create_links_from_urls',
    },
    'engine.office_export': {
        'export_document': 'export_document',
        'supported_export_formats': 'supported_formats',
    },
    'engine.table_export': {
        'detect_tables': 'detect_table_regions',
    },
    'engine.image_export': {
        'export_images': 'export_images',
    },
    'engine.metadata': {
        'get_metadata': 'get_metadata',
        'set_metadata': 'set_metadata',
        'strip_metadata': 'strip_metadata',
    },
    'engine.reversion': {
        'get_pdf_version': 'get_pdf_version',
        'set_pdf_version': 'set_pdf_version',
    },
    'engine.doc_properties': {
        'get_initial_view': 'get_initial_view',
        'set_initial_view': 'set_initial_view',
        'get_advanced_properties': 'get_advanced_properties',
        'set_advanced_properties': 'set_advanced_properties',
        'set_document_language': 'set_document_language',
        'set_document_title': 'set_document_title',
        'set_page_tab_order': 'set_page_tab_order',
    },
    'engine.font_inventory': {
        'list_document_fonts': 'list_document_fonts',
    },
    'engine.inspect': {
        'get_page_count': 'get_page_count',
        'get_page_info': 'get_page_info',
        'check_encrypted': 'check_encrypted',
        'unlock': 'unlock',
    },
    'engine.credentials': {
        'open_document': 'open_document',
        'open_document_attempt': 'open_document_attempt',
        'close_document': 'close_document',
        'document_permissions': 'document_permissions',
        'share_document': 'share_document',
    },
    'engine.sealed_edit': {
        'sealed_plaintext': 'sealed_plaintext',
        'sealed_reseal': 'sealed_reseal',
    },
    'engine.repair': {
        'repair': 'repair',
    },
    'engine.rebuild': {
        'rebuild': 'rebuild',
    },
    'engine.recover': {
        'recover': 'recover',
    },
    'engine.check': {
        'check': 'check',
    },
    'engine.document_health': {
        'document_health': 'document_health',
        'document_health_begin': 'document_health_begin',
        'document_health_step': 'document_health_step',
        'document_health_end': 'document_health_end',
    },
    'engine.outline': {
        'get_outline': 'get_outline',
        'set_outline': 'set_outline',
    },
    'engine.derived_nav': {
        'preview_structure_outline': 'preview_structure_outline',
        'outline_from_structure': 'outline_from_structure',
    },
    'engine.read_aloud': {
        'read_aloud_page': 'read_aloud_page',
    },
    'engine.threads': {
        'list_threads': 'list_threads',
        'set_threads': 'set_threads',
    },
    'engine.document_js': {
        'list_document_js': 'list_document_js',
        'set_document_js': 'set_document_js',
    },
    'engine.redact': {
        'redact': 'redact',
    },
    'engine.redact_document': {
        'remove_redaction_residue': 'remove_redaction_residue',
    },
    'engine.search_redact': {
        'search_and_redact': 'search_and_redact',
    },
    'engine.sanitize': {
        'audit_hidden_information': 'audit_hidden_information',
        'sanitize_pdf': 'sanitize_pdf',
    },
    'engine.space_audit': {
        'audit_space_usage': 'audit_space_usage',
    },
    'engine.watermark': {
        'watermark': 'watermark',
    },
    'engine.compare': {
        'compare_text': 'compare_text',
        'compare_visual': 'compare_visual',
    },
    'engine.forms': {
        'read_form_fields': 'read_form_fields',
        'fill_form_fields': 'fill_form_fields',
        'reset_form_fields': 'reset_form_fields',
        'export_form_data': 'export_form_data',
        'import_form_data': 'import_form_data',
        'set_widget_visibility': 'set_widget_visibility',
    },
    'engine.form_detect': {
        'detect_form_fields': 'detect_form_fields',
    },
    'engine.form_prepare': {
        'create_detected_fields': 'create_detected_fields',
        'prepare_form_fields': 'prepare_form_fields',
    },
    'engine.form_authoring': {
        'set_field_lock': 'set_field_lock',
        'author_vertical_field_font': 'author_vertical_field_font',
        'author_choice_appearance': 'author_choice_appearance',
        'set_field_actions': 'set_field_actions',
        'set_field_description': 'set_field_description',
    },
    'engine.ocr_layer': {
        'apply_ocr_layer': 'apply_ocr_layer',
    },
    'engine.recognize': {
        'recognize': 'recognize',
        'recognize_raster': 'recognize_raster',
    },
    'engine.enhance_scan': {
        'analyze_scan': 'analyze_scan',
        'enhance_scan': 'enhance_scan',
    },
    'engine.batch_ocr': {
        'batch_ocr': 'batch_ocr',
        'ocr_file': 'ocr_file',
        'remove_empty_folders': 'remove_empty_folders_in',
    },
    'engine.recognize_music': {
        'recognize_music_prepare': 'recognize_music_prepare',
        'recognize_music_run': 'recognize_music_run',
        'recognize_music_publish': 'recognize_music_publish',
        'recognize_music_attach': 'recognize_music_attach',
        'recognize_music_discard': 'recognize_music_discard',
    },
    'engine.guided_actions': {
        'run_action': 'run_action',
    },
    'engine.autotag': {
        'autotag': 'autotag',
    },
    'engine.page_images': {
        'list_page_images': 'list_page_images',
        'delete_page_image': 'delete_page_image',
        'replace_page_image': 'replace_page_image',
        'extract_page_image': 'extract_page_image',
        'transform_page_image': 'transform_page_image',
        'transform_page_images': 'transform_page_images',
        'delete_page_images': 'delete_page_images',
        'add_page_image': 'add_page_image',
        'add_page_vector_graphic': 'add_page_vector_graphic',
        'crop_page_image': 'crop_page_image',
        'set_image_opacity': 'set_image_opacity',
    },
    'engine.image_resolution': {
        'summarize_image_resolution': 'summarize_image_resolution',
    },
    'engine.page_vectors': {
        'list_page_vectors': 'list_page_vectors',
        'list_page_geometry': 'list_page_geometry',
        'delete_page_vector': 'delete_page_vector',
        'transform_page_vector': 'transform_page_vector',
        'restyle_page_vector': 'restyle_page_vector',
    },
    'engine.text_runs': {
        'replace_text_run': 'replace_text_run',
        'restyle_text_run': 'restyle_text_run',
        'convert_text_run': 'convert_text_run',
    },
    'engine.text_paragraphs': {
        'list_text_paragraphs': 'list_text_paragraphs',
        'replace_paragraph_text': 'replace_paragraph_text',
        'merge_paragraph_with_previous': 'merge_paragraph_with_previous',
    },
    'engine.spelling': {
        'list_dictionaries': 'list_dictionaries',
        'check_spelling': 'check_spelling',
        'check_text': 'check_text',
        'document_language': 'document_language',
        'spelling_suggestions': 'spelling_suggestions',
        'add_user_dictionary': 'add_user_dictionary',
    },
    'engine.distill': {
        'distill': 'distill',
    },
    'engine.create_pdf': {
        'create_pdf': 'create_pdf',
    },
    'engine.create_pdf_folders': {
        'list_source_folders': 'list_source_folders',
        'create_pdf_folders': 'create_pdf_folders',
    },
    'engine.system_fonts': {
        'list_system_fonts': 'list_system_fonts',
    },
    'engine.text_authoring': {
        'add_text_box': 'add_text_box',
        'measure_text_box': 'measure_text_box',
    },
    'engine.text_box': {
        'text_box_appearance': 'text_box_appearance',
    },
    'engine.printer': {
        'print': 'print_pdf',
        'print_preview': 'print_preview',
        'print_preview_cleanup': 'print_preview_cleanup',
    },
    'engine.print_layout': {
        'printed_job': 'printed_job',
    },
    'engine.signatures': {
        'verify_signatures': 'verify_signatures',
        'sign_pdf': 'sign_pdf',
        'generate_signer': 'generate_signer',
        'list_pkcs11_certificates': 'list_pkcs11_certificates',
    },
    'engine.csc_signer': {
        'list_csc_credentials': 'list_csc_credentials',
    },
    'engine.stamp_appearance': {
        'preview_stamp_appearance': 'preview_appearance',
    },
    'engine.incremental': {
        'transplant_incremental': 'transplant_incremental',
        'signature_policy': 'signature_policy',
    },
    'engine.redact_marks': {
        'save_redaction_marks': 'save_redaction_marks',
        'list_redact_annotations': 'list_redact_annotations',
    },
}
RPC_METHODS = tuple(method for handlers in HANDLER_MODULES.values() for method in handlers)

# These optional scan-related modules stay out of the window startup preloader.
# Batch OCR loads the NumPy-backed enhancer only when enhancement is requested.
_DEFERRED_PRELOAD_MODULES = frozenset({
    "engine.enhance_scan",
    "engine.batch_ocr",
    "engine.guided_actions",
})

@lru_cache(maxsize=None)
def _resolve(method: str):
    for module_name, handlers in HANDLER_MODULES.items():
        function_name = handlers.get(method)
        if function_name is not None:
            return getattr(import_module(module_name), function_name)
    raise KeyError(f"Unknown engine method: {method}")

def lazy_handler(method: str):
    """Resolve one handler only when its RPC method is first called."""
    def invoke(*args, **kwargs):
        return _resolve(method)(*args, **kwargs)
    return invoke

def preload_handlers() -> None:
    """Warm feature modules after the JSON-RPC ping can already be served."""
    for module_name in HANDLER_MODULES:
        if module_name in _DEFERRED_PRELOAD_MODULES:
            continue
        try:
            import_module(module_name)
        except Exception as exc:  # keep the interactive server alive; RPC reports a feature import error if used
            print(f"engine preload failed for {module_name}: {exc}", file=sys.stderr, flush=True)


def should_preload_handlers(argv) -> bool:
    """Only the persistent interactive process pays for background warmup.

    Health and one-shot workers have memory and lifetime constraints; lazy
    resolution remains available there without importing unrelated features.
    """
    return "--spectra-role=window" in argv


def modules_to_preload_before_server(argv, environ=None) -> tuple[str, ...]:
    """Load heavy, first-call modules before the JSON-RPC reader starts.

    The reader thread can stall first-use imports in these workers. Keep the
    modules out of the persistent window process so its first usable window
    does not wait for them.
    """
    env = os.environ if environ is None else environ
    role = next((arg.split("=", 1)[1] for arg in argv if arg.startswith("--spectra-role=")), "")
    surface = env.get("SPECTRAPDF_ENGINE_SURFACE")
    modules: list[str] = []
    if role in {"job", "work"} or surface == "cli":
        modules.append("engine.mrc")
    if role == "run" or surface == "cli":
        modules.append("engine.guided_actions")
    return tuple(modules)
