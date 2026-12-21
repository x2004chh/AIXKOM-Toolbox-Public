// Success shapes at the Python AppApi boundary. The Rust transport always wraps data.
export const shapes = Object.freeze({
  read_doudian_workbench: 'expanded',
  qianchuan: 'wrapped',
  qianchuan_lookup_settings: 'wrapped',
  choose_qianchuan_product_file: 'wrapped',
  compare_qianchuan_plan_file: 'wrapped',
  read_qianchuan_product_view: 'wrapped',
  qianchuan_workbench_lookup: 'wrapped',
  qianchuan_batch_accounts: 'wrapped',
  qianchuan_local_oauth: 'wrapped',
  qianchuan_background_session: 'wrapped',
  qianchuan_background_window: 'wrapped',
  qianchuan_existing_plan: 'wrapped',
  prepare_qianchuan_form: 'wrapped',
  qianchuan_workbench_roi: 'wrapped',
  qianchuan_workbench_receipt: 'wrapped',
  qianchuan_workbench_batch: 'wrapped',
  bootstrap: 'direct',
  query_uid: 'direct',
  copy_uid: 'ack',
  grade_preview: 'direct',
  grade_stage: 'direct',
  add_files: 'direct',
  add_folder: 'direct',
  import_paths: 'direct',
  update_item_notes: 'direct',
  thumbnails: 'direct',
  add_watermark: 'direct',
  rename_watermark: 'direct',
  save_preset: 'direct',
  delete_preset: 'direct',
  rename_preset: 'direct',
  clear_files: 'direct',
  choose_watermark: 'direct',
  choose_output: 'direct',
  watermark_preview_source: 'direct',
  preview: 'direct',
  compression_estimate: 'direct',
  start_export: 'ack',
  progress: 'direct',
  stop_export: 'ack',
  retry_failed: 'ack',
  liveclip_status: 'direct',
  launch_liveclip: 'ack',
  open_liveclip_videos: 'ack',
  open_output: 'ack',
  history: 'direct',
  update_preferences: 'direct',
  save_session: 'ack',
  update_rule: 'direct',
  save_template: 'direct',
  load_template: 'direct',
});

// Rust-only methods have no Python boundary shape. Keep the AppApi map stable.
const liveclipRustShapes = Object.freeze(Object.fromEntries(["liveclip_snapshot","liveclip_events","liveclip_task","liveclip_tasks","liveclip_submit","liveclip_cancel_checked","liveclip_retry_task","liveclip_rooms","liveclip_mutate_room","liveclip_source_capabilities","liveclip_observe_room","liveclip_start_recording","liveclip_capture_status","liveclip_stop_recording_checked","liveclip_media","liveclip_projects","liveclip_open_project","liveclip_project_work","liveclip_create_project","liveclip_rebind_project_media","liveclip_transcripts","liveclip_import_srt","liveclip_edit_transcript","liveclip_rule_versions","liveclip_write_rule_version","liveclip_rules_report","liveclip_review_state","liveclip_review_details","liveclip_create_review_draft","liveclip_revise_review","liveclip_approved_plan","liveclip_submit_export","liveclip_exports","liveclip_export_receipt","liveclip_settings","liveclip_import_preview","liveclip_confirm_import","liveclip_import_batch","liveclip_local_import_progress","liveclip_choose_local_media","liveclip_choose_rebind_file","liveclip_choose_export_directory","liveclip_choose_legacy_root","liveclip_preview_media","liveclip_open_export_directory","liveclip_diagnostics","liveclip_rename_project","liveclip_rename_media","liveclip_add_product_mark","liveclip_delete_product_mark"].map(name => [name, 'direct'])));
const rustShapes = Object.freeze(Object.fromEntries(['status','prepare','categories','list','apply','defer','decline','reopen'].map(name=>['upgrade_import_'+name,'direct'])));
export function restoreSuccess(name, reply) {
  switch (shapes[name] || rustShapes[name] || liveclipRustShapes[name]) {
    case 'direct':
      return reply.data;
    case 'wrapped': {
      const result = {ok: true, data: reply.data};
      for (const key of ['stale', 'query_seq']) {
        if (Object.hasOwn(reply, key)) result[key] = reply[key];
      }
      return result;
    }
    case 'expanded':
      return {ok: true, ...reply.data};
    case 'ack':
      return {ok: true};
    default:
      throw new Error(`桥接方法缺少回包适配：${name}`);
  }
}
