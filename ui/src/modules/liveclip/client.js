
import {listen} from '@tauri-apps/api/event';

const methods = Object.freeze({
  snapshot: 'snapshot', events: 'events', task: 'task', submit: 'submit',
  cancel: 'cancel_checked', retry: 'retry_task', tasks: 'tasks',
  rooms: 'rooms', mutateRoom: 'mutate_room', sourceCapabilities: 'source_capabilities',
  observeRoom: 'observe_room', startRecording: 'start_recording',
  captureStatus: 'capture_status', stopRecording: 'stop_recording_checked',
  media: 'media', projects: 'projects', openProject: 'open_project', projectWork: 'project_work',
  createProject: 'create_project', rebindProjectMedia: 'rebind_project_media',
  transcripts: 'transcripts', importSrt: 'import_srt', editTranscript: 'edit_transcript',
  ruleVersions: 'rule_versions', writeRuleVersion: 'write_rule_version', rulesReport: 'rules_report',
  reviewState: 'review_state', reviewDetails: 'review_details', createReviewDraft: 'create_review_draft',
  reviseReview: 'revise_review', approvedPlan: 'approved_plan',
  submitExport: 'submit_export', exports: 'exports', exportReceipt: 'export_receipt',
  settings: 'settings', importPreview: 'import_preview', confirmImport: 'confirm_import',
  importBatch: 'import_batch', localImportProgress: 'local_import_progress', chooseLocalMedia: 'choose_local_media',
  chooseRebindFile: 'choose_rebind_file', chooseExportDirectory: 'choose_export_directory',
  chooseLegacyRoot: 'choose_legacy_root', previewMedia: 'preview_media',
  openExportDirectory: 'open_export_directory', diagnostics: 'diagnostics',
});

export function builtinReady(ready, capabilities) {
  const capability = capabilities?.liveclip;
  return Boolean(ready && capability?.state === 'available' &&
    capability.mode === 'builtin' && capability.ui_contract === 1);
}

export function available(features, name) {
  return features?.[name]?.state === 'available';
}

export function capabilityMessage(features, name) {
  const feature = features?.[name];
  return feature?.message || (feature?.code ? '能力受限（' + feature.code + '）' : '能力受限');
}

export function createLiveclipClient({call}) {
  return Object.fromEntries(Object.entries(methods).map(([operation, name]) => [
    operation, async (...args) => {
      try {
        return await call('liveclip_' + name, ...args);
      } catch (cause) {
        const diagnostic = cause?.diagnostic;
        const error = new Error(cause?.message || '直播服务暂不可用。', {cause});
        error.code = diagnostic?.code || cause?.code;
        error.retryable = diagnostic?.retryable;
        error.retryAtMs = diagnostic?.retry_at_ms;
        throw error;
      }
    },
  ]));
}

// Notifications only wake the durable event reader. Polling also works without them.
export function subscribeWake(notify) {
  let active = true;
  let unsubscribe;
  listen('liveclip-wake', () => {if (active) notify();}).then(cleanup => {
    if (active) unsubscribe = cleanup;
    else cleanup();
  }).catch(() => {});
  return () => {active = false; unsubscribe?.();};
}

export function sourceStateLabel(state) {
  switch (state) {
    case 'reauthorization_required': return '需重新授权';
    case 'revoked': return '授权已撤销';
    case 'source_observation_stale': return '场次确认已失效，请重新检查来源。';
    default: return '';
  }
}