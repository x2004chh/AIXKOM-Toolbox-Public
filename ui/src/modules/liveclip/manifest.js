import {Video} from 'lucide-react';

export default {
  moduleId: 'liveclip',
  id: 'liveclip', label: '录制与切片', title: '直播录制与切片', category: '直播视频',
  keywords: ['直播录制', '直播自动剪辑', '开播监控', 'HotClip', '转写', '商品剪辑'],
  icon: Video, mode: 'Windows', order: 0,
  description: '管理直播间和录像，转写录制原片并导出商品切片。',
  minimumMethods: ['liveclip_status', 'launch_liveclip', 'open_liveclip_videos'],
  loadPage: () => import('./Page.jsx'),
};
