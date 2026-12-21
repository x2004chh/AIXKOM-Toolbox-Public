
export const fixtureMarker = 'L9_OFFLINE_FIXTURE_ONLY_7E39';
export const allFeatures = Object.fromEntries([
  'room_management', 'source', 'capture', 'recording_dispatch', 'project_management',
  'local_import', 'choose_local_media', 'choose_rebind_file', 'external_media_resolver',
  'preview_media', 'speech', 'subtitle_import', 'subtitle_edit', 'rules', 'rule_management',
  'review', 'review_details', 'project_work', 'tasks', 'task_control', 'export',
  'choose_export_directory', 'open_export_directory', 'diagnostics',
  'choose_legacy_root', 'legacy_import', 'subscribe_wake',
].map(key => [key, {state: 'available'}]));

export const readyCapability = {state: 'available', mode: 'builtin', ui_contract: 1, features: allFeatures};
const hash = 'a'.repeat(64);
const epochTime = 1_800_000_000_000;
const originalId = 'track-raw';
const mediaId = 'test-media';
const ruleId = 'rules-v1';
const roomId = 'room-1';

function fault(code, message, retryable = false) {
  throw Object.assign(new Error(message), {diagnostic: {code, retryable}});
}

export function makeSegments(count) {
  return Array.from({length: count}, (_, index) => ({
    segment_id: 'seg-' + index, time: {start_ms: index * 1500, end_ms: index * 1500 + 1000},
    text: index === count - 1 && count > 3 ? '最后一个可搜商品' : index === 15000 ? '中段唯一搜索词' : '商品字幕 ' + index,
    raw_segment_ids: [],
  }));
}

export function makeFixture({long = false} = {}) {
  const calls = [];
  const subscribers = new Set();
  const tasks = new Map();
  const requests = new Map();
  const exports = [];
  const transcripts = [];
  const projects = [];
  const media = [];
  const batches = new Map();
  const observations = {live: false};
  let floor = 0;
  let generation = 'fixture-db';
  let clock = epochTime;
  let events = [];
  let recording = null;
  let review = null;
  const reviewHistory = new Map();
  let report = null;
  let room = {
    room_id: roomId, revision: 1, armed: false, removed: false, state: 'offline',
    settings: {provider: 'fixture', room_key: '100', source_ref: 'fixture-ref',
      display_name: '离线主播', media_settings: {}, route_settings: [{lane: 'transcribe', parameters: {}, rule_version_id: null}]},
  };
  let silence = false;
  let failedDestination = null;
  let destinationCounter = 0;
  const segments = makeSegments(long ? 20000 : 3);
  const duration = segments.length * 1500;
  const rules = [{
    rule_version_id: ruleId, pack_id: 'pack-1', version: 1, sha256: hash,
    display_name: '商品词规则', canonical_rules: {products: ['商品']}, source: 'local',
  }];

  function change(kind, id, payload = {}) {
    const sequence = (events.at(-1)?.sequence || floor) + 1;
    events.push({sequence, kind, job_id: id, payload, ts: ++clock});
    if (!silence) for (const wake of subscribers) wake();
  }

  function createTask(kind, requestedId) {
    const task_id = requestedId || kind + '-' + (tasks.size + 1);
    const task = {task_id, kind, state: 'queued', revision: 1, retry_at_ms: null,
      cancel_requested: false, checkpoint: null, error: null};
    tasks.set(task_id, task);
    change('queued', task_id);
    return task;
  }

  function setTask(task, state, checkpoint = null) {
    Object.assign(task, {state, checkpoint, revision: task.revision + 1});
    change('task_state', task.task_id, {state});
  }

  function receipt(task, created = true) {
    return {task_id: task.task_id, state: task.state, created};
  }

  function save(command, input, expected, execute) {
    const signature = JSON.stringify([command.expected_revision, input]);
    const previous = requests.get(command.request_id);
    if (previous) {
      if (previous.signature !== signature) fault('request_conflict', '同一请求号的参数已变化。');
      return previous.result;
    }
    if (expected !== command.expected_revision) fault('revision_conflict', '当前修订已变化。');
    const result = structuredClone(execute());
    requests.set(command.request_id, {signature, result});
    return result;
  }

  function claim() {
    if (tasks.has('recording-1')) return receipt(tasks.get('recording-1'), false);
    const task = createTask('recording', 'recording-1');
    recording = {recording_id: 'record-1', room_id: roomId, broadcast_id: 'show-1', revision: 1,
      state: 'recording', attempt: 1, next_segment: 1, last_write_at_ms: clock,
      route_dispatch_available: true, error: null};
    room.state = 'recording';
    setTask(task, 'running');
    return receipt(task);
  }

  function seal(state = 'complete', dispatch = false) {
    recording = {...recording, state, revision: recording.revision + 1, next_segment: 2};
    room.state = state;
    setTask(tasks.get('recording-1'), state === 'paused' ? 'paused' : 'succeeded');
    if (!media.length) media.push({media_id: mediaId, display_name: '离线封片', duration_ms: duration,
      file_bytes: 100000, sha256: hash, sealed: true, recording_id: recording.recording_id});
    change('segment_closed', 'recording-1', {media_id: mediaId});
    if (dispatch && ![...tasks.values()].some(row => row.kind === 'transcribe')) createTask('transcribe');
  }

  function completeTrack() {
    if (!transcripts.length) transcripts.push({transcript_id: originalId, media_id: mediaId,
      base_transcript_id: null, parent_transcript_id: null, revision: 0, state: 'complete', source: 'asr', segments});
  }

  if (long) {
    claim();
    seal();
    completeTrack();
  }

  const handlers = {
    snapshot() {
      const active_tasks = [...tasks.values()].filter(row => ['queued', 'running', 'stopping', 'recovering', 'paused'].includes(row.state));
      return {cursor: {database_generation: generation, sequence: events.at(-1)?.sequence || floor},
        floor, recordings: recording ? [recording] : [], active_tasks,
        summary: {queued: active_tasks.filter(row => row.state === 'queued').length,
          active: active_tasks.filter(row => row.state === 'running').length, paused: 0,
          failed: [...tasks.values()].filter(row => row.state === 'failed').length}};
    },
    events(cursor, limit) {
      const high_watermark = events.at(-1)?.sequence || floor;
      const reason = cursor.database_generation !== generation ? 'database_generation_mismatch' :
        cursor.sequence < floor ? 'expired' : cursor.sequence > high_watermark ? 'future' : null;
      if (reason) return {status: 'rebuild', reason, database_generation: generation, floor, high_watermark};
      const page = events.filter(event => event.sequence > cursor.sequence).slice(0, limit);
      return {status: 'page', events: page, next_cursor: {...cursor, sequence: page.at(-1)?.sequence ?? cursor.sequence},
        floor, high_watermark};
    },
    task: id => tasks.get(id) ?? fault('not_found', '任务未找到。'),
    tasks: ({state}) => ({items: [...tasks.values()].filter(row => !state || state === row.state), next_after: null}),
    rooms: () => room.removed ? [] : [room],
    mutate_room: (command, changeInput) => save(command, changeInput, changeInput.Create ? 0 : room.revision, () => {
      const [type, value] = Object.entries(changeInput)[0];
      if (type === 'SetArmed') {
        room.armed = value.armed;
        room.state = room.armed ? 'monitoring' : 'offline';
      }
      if (type === 'Create' || type === 'Update') room.settings = value.settings || value;
      if (type === 'Remove') room.removed = true;
      room.revision++;
      change('monitor_updated', roomId);
      return room;
    }),
    source_capabilities: () => [{provider: 'fixture', requires_authorization: false, supports_stable_broadcast_id: true}],
    observe_room: () => observations.live ? {state: 'live', actual_quality: '1080p',
      confirmation_required: false, observation_ref: null} : {state: 'offline'},
    start_recording: () => claim(),
    capture_status: () => ({recording, gaps: [{gap_id: 'gap-1', observed_at_ms: 10, end_ms: null,
      time_basis: 'recording_relative', reason: '模拟断档'}], disk_state: 'unknown', terminal: null,
      actual_quality: '1080p', task_id: 'recording-1', task_revision: tasks.get('recording-1').revision}),
    stop_recording_checked: (command, id, mode) => save(command, [id, mode], recording.revision, () => {
      if (!['pause', 'save_only', 'save_and_dispatch'].includes(mode)) fault('invalid_input', '不支持的停止方式。');
      seal(mode === 'pause' ? 'paused' : 'stopped', mode === 'save_and_dispatch');
      return recording;
    }),
    media: (limit, after) => media.filter(item => item.media_id > (after || '')).slice(0, limit),
    projects: () => projects,
    open_project: id => projects.find(row => row.project_id === id) ?? fault('not_found', '项目未找到。'),
    create_project: (command, name, ids) => save(command, [name, ids], 0, () => {
      const project = {project_id: 'project-' + (projects.length + 1), display_name: name, revision: 1,
        media: ids.map(media_id => ({media_id, linked: true, sha256: hash}))};
      projects.push(project);
      change('project_created', project.project_id);
      return project;
    }),
    rebind_project_media: (command, binding) => {
      const project = handlers.open_project(binding.project_id);
      return save(command, binding, project.revision, () => {
        project.media.find(row => row.media_id === binding.media_id).linked = true;
        project.revision++;
        change('project_rebound', project.project_id);
        return project;
      });
    },
    project_work: () => ({items: review ? [{media_id: mediaId, transcript_id: review.transcript_id,
      transcript_revision: 0, rules_task_id: review.task_id, review_id: review.review_id}] : []}),
    submit: request => save({request_id: request.request_id, expected_revision: 0}, request, 0, () =>
      receipt(createTask(request.kind))),
    cancel_checked: (command, id) => save(command, ['cancel', id], tasks.get(id).revision, () => {
      const task = tasks.get(id);
      setTask(task, 'cancelled');
      return task;
    }),
    retry_task: (command, id) => save(command, ['retry', id], tasks.get(id).revision, () => {
      const task = tasks.get(id);
      setTask(task, 'queued');
      if (task.kind === 'recording') {
        recording.state = 'recording';
        recording.revision++;
        setTask(task, 'running');
      }
      return task;
    }),
    transcripts: id => id === mediaId ? transcripts : [],
    import_srt: (command, id, input) => save(command, [id, input], 0, () => {
      const row = {transcript_id: 'track-srt', media_id: id, revision: 0, state: 'complete', source: 'srt',
        segments: makeSegments(1), base_transcript_id: null, parent_transcript_id: null};
      transcripts.push(row);
      change('srt_import', row.transcript_id);
      return row;
    }),
    edit_transcript: (command, id, cues) => {
      const current = transcripts.filter(row => row.transcript_id === id || row.base_transcript_id === id).at(-1);
      return save(command, [id, cues], current.revision, () => {
        const row = {...current, transcript_id: id + '-' + (current.revision + 1),
          parent_transcript_id: current.transcript_id, base_transcript_id: id, source: 'manual',
          revision: current.revision + 1, segments: cues};
        transcripts.push(row);
        change('transcript_edit', row.transcript_id);
        return row;
      });
    },
    rule_versions: () => rules,
    write_rule_version: (command, input) => {
      const [kind, value] = Object.entries(input)[0];
      const previous = rules.find(row => row.pack_id === value.pack_id);
      return save(command, input, previous?.version ?? 0, () => {
        const row = {...previous, display_name: value.display_name || previous?.display_name,
          pack_id: value.pack_id || 'pack-' + (rules.length + 1), rule_version_id: 'rules-v' + (rules.length + 1),
          version: (previous?.version ?? 0) + 1, sha256: hash, source: 'local',
          canonical_rules: value.rules || rules.find(rule => rule.rule_version_id === value.rule_version_id)?.canonical_rules};
        rules.unshift(row);
        change(kind, row.rule_version_id);
        return row;
      });
    },
    rules_report: () => report,
    create_review_draft: (command, draft) => save(command, draft, 0, () => {
      review = {...draft, review_id: 'review-1', revision: 1, plan_version: 1, state: 'draft', undo_revisions: [], history: [{revision: 1, action: 'created', operator_id: 'local', reason: ''}]};
      reviewHistory.set(1, structuredClone(review.plan));
      change('review_created', draft.task_id, {review_id: review.review_id});
      return handlers.review_state();
    }),
    review_state: () => {
      const {review_id, revision, plan_version, state} = review;
      return {review_id, revision, plan_version, state};
    },
    review_details: () => review,
    revise_review: (command, update) => save(command, update, review.revision, () => {
      review.undo_revisions.push(review.revision);
      review.revision++;
      if (update.change.kind === 'edit') {
        review.plan = update.change.plan;
        review.plan_version++;
      }
      if (update.change.kind === 'undo') {
        review.plan_version++;
        review.plan = {...reviewHistory.get(update.change.revision), version: review.plan_version};
      }
      reviewHistory.set(review.revision, structuredClone(review.plan));
      review.history.push({revision: review.revision, action: update.change.kind, operator_id: update.operator_id, reason: update.reason});
      review.state = ({approve: 'approved', reject: 'rejected'})[update.change.kind] || 'draft';
      change('review_revision', update.task_id);
      return handlers.review_state();
    }),
    approved_plan: (id, revision) => {
      if (review.review_id !== id || review.revision !== revision || review.state !== 'approved') {
        fault('revision_conflict', '计划当前不可用。');
      }
      return {review_id: id, review_revision: revision, plan_sha256: hash, plan: review.plan,
        transcript_id: review.transcript_id, rule_version_id: review.rule_version_id};
    },
    choose_local_media: () => [{media_ref: 'chosen-media', display_name: '本地素材'}],
    choose_rebind_file: () => ({readonly_ref: 'chosen-rebind', display_name: '重绑文件'}),
    choose_legacy_root: () => ({root_ref: 'old-root', display_path: '旧工作区'}),
    choose_export_directory: () => {
      const destination_key = 'directory-' + ++destinationCounter;
      return {destination_key, display_path: '离线输出目录 ' + destinationCounter};
    },
    submit_export: (command, request) => save(command, request, review.revision, () => {
      handlers.approved_plan(request.review_id, request.review_revision);
      if (request.destination_key === failedDestination) fault('publication_conflict', '目标目录存在冲突。');
      const task = createTask('export');
      exports.push({...request, export_id: 'export-' + (exports.length + 1), task_id: task.task_id,
        request_id: command.request_id, plan_sha256: hash, state: 'queued', items: []});
      return receipt(task);
    }),
    exports: () => exports,
    export_receipt: id => exports.find(row => row.task_id === id) ?? fault('not_found', '回执未找到。'),
    preview_media: () => ({url: '/fixture-preview.webm', mime: 'video/webm', expires_at_ms: clock + 1000}),
    open_export_directory: () => null,
    settings: () => ({schema_version: 1, storage_directory: fixtureMarker, export_directory_publisher: true,
      external_media_resolver: true}),
    diagnostics: () => ({models: [{id: 'whisper-cpu', name: 'Whisper CPU', available: true}],
      media: {name: 'FFmpeg', message: '离线诊断可用'}}),
    import_preview: () => ({preview_ref: 'legacy-test', preview: {workspace_id: 'old-1', snapshot_sha256: hash,
      records: [{source_kind: 'rule', source_key: 'old-rule', source_version: '1', content_sha256: hash,
        compatibility: 'imported', sanitized_payload: {}, isolation_reason: null, missing_refs: []}]}}),
    confirm_import: (command, preview, indices) => save(command, [preview, indices], 0, () => {
      const task = createTask('import');
      batches.set(task.task_id, {batch_id: 'batch-1', task_id: task.task_id, workspace_id: 'old-1',
        snapshot_sha256: hash, state: 'queued'});
      return receipt(task);
    }),
    import_batch: id => batches.get(id),
    liveclip_status: () => ({available: true, existing_workspace: false, workspace: '离线旧入口', videos_available: true}),
    launch_liveclip: () => null,
    open_liveclip_videos: () => fault('invalid_input', '录像文件夹尚未创建'),
  };

  return {
    calls,
    subscribeWake(wake) {
      subscribers.add(wake);
      return () => subscribers.delete(wake);
    },
    async wire(method, ...args) {
      calls.push([method, ...args]);
      const handler = handlers[method] || handlers[method.slice('liveclip_'.length)];
      try {
        if (!handler) fault('not_found', '模拟方法未定义 ' + method);
        return {ok: true, data: structuredClone(handler(...args))};
      } catch (error) {
        if (!error.diagnostic) throw error;
        return {ok: false, code: 'invalid_args', error: error.message, diagnostic: error.diagnostic};
      }
    },
    advance(step) {
      switch (step) {
        case 'live':
          observations.live = true;
          if (room.armed) claim();
          break;
        case 'seal':
          seal();
          break;
        case 'speech_window': {
          const task = [...tasks.values()].find(row => row.kind === 'transcribe');
          setTask(task, 'running', {version: 1, position: {completed_windows: 1, total_windows: 2}});
          break;
        }
        case 'transcribed': {
          completeTrack();
          const task = [...tasks.values()].find(row => row.kind === 'transcribe');
          setTask(task, 'succeeded');
          break;
        }
        case 'rules': {
          const task = [...tasks.values()].find(row => row.kind === 'rules');
          report = {media_id: mediaId, transcript_revision_id: originalId, rule_version_id: ruleId, rule_sha256: hash,
            candidates: [{product_key: '测试商品', time: {start_ms: 0, end_ms: 2500},
              evidence_segment_ids: ['seg-0', 'seg-1'], reasons: ['命中商品别名'], conflicts: []}],
            diagnostics_available: true, diagnostics: []};
          setTask(task, 'succeeded');
          break;
        }
        case 'export':
          for (const row of exports) {
            row.state = 'published';
            row.items = [['clip.mp4', 'video'], ['clip.srt', 'subtitles'], ['manifest.json', 'manifest']].map(
              ([relative_path, kind], item_no) => ({relative_path, kind, item_no, state: 'verified', sha256: hash,
                file_bytes: 1234, verification: {verified: true}, error: null}));
            setTask(tasks.get(row.task_id), 'succeeded');
          }
          break;
        default:
          throw new Error('未知测试步骤 ' + step);
      }
    },
    omitWake(value) {silence = value;},
    prune() {floor = events.at(-1)?.sequence || floor; events = [];},
    replaceDatabase() {generation = 'fixture-db-replaced'; this.prune();},
    failDirectory(key) {failedDestination = key;},
    bumpReview() {
      review.undo_revisions.push(review.revision++);
      review.history.push({revision: review.revision, action: 'edit', operator_id: 'local', reason: '外部修订'});
      reviewHistory.set(review.revision, structuredClone(review.plan));
      change('review_revision', review.task_id);
    },
    unlink() {projects[0].media[0].linked = false; change('media_unlinked', projects[0].project_id);},
  };
}
