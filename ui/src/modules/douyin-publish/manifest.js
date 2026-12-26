import {Clapperboard} from 'lucide-react';

export default {
  moduleId: 'douyin-publish', id: 'douyin-publish', label: '抖音发布',
  title: '抖音发布', category: '直播视频', order: 1, icon: Clapperboard,
  keywords: ['口播', '挂车', '发布工作台', '排期'], mode: '本机 AI',
  description: '选择抖音账号，批量转录视频、生成文案、分配商品并核对定时计划。',
  minimumMethods: [], loadPage: () => import('./Page.jsx'),
};
