import {lazy} from 'react';
import {ContactRound, Minimize2, Palette, ScanSearch, Stamp} from 'lucide-react';

const compatibilityTools = [
  {
    id: 'qianchuan', label: '千川乘方', title: '商品卡计划工作台', category: '千川投放',
    keywords: ['查漏', '账户', 'ROI', '预算', '商城流量', '批量建计划', '主页视频'],
    icon: ScanSearch, Page: lazy(() => import('./Qianchuan')), mode: '店铺投放',
    description: '核对缺少商品卡计划的商品，批量设置预算、抖音号与主页视频，并管理计划 ROI。',
  },
  {
    id: 'color-grade', label: '商品调色', title: '商品调色', category: '商品图片',
    keywords: ['LightCraft', '调色', '曝光', '白平衡', '蒙版', '批量校色'],
    icon: Palette, Page: lazy(() => import('./ColorGrade')), mode: '本机处理',
    description: '调整商品色彩和局部明暗，整组同步后直接添加水印或压缩主图。',
  },
  {
    id: 'compressor', label: '主图压缩', title: '电商主图压缩', category: '商品图片',
    icon: Minimize2, workspace: 'images', mode: '本机处理',
    description: '按目标体积和规格批量处理主图，可同时导出有水印和无水印两个版本。',
  },
  {
    id: 'watermark', label: '批量水印', title: '批量图片水印', category: '商品图片',
    icon: Stamp, workspace: 'images', mode: '本机处理',
    description: '给同一批图片分别添加多套水印，按水印名称和素材文件夹归档。',
  },
  {
    id: 'uid', label: 'UID 查询', title: '达人 UID 查询', category: '达人运营',
    keywords: ['UID查询器', '抖音号查询'],
    icon: ContactRound, Page: lazy(() => import('./UidLookup')), mode: '联网查询',
    description: '输入抖音号或粘贴达人主页分享消息，核对昵称并复制数字 UID。',
  },
];

const manifests = import.meta.glob('./modules/*/manifest.js', {eager: true, import: 'default'});
const ids = new Set(compatibilityTools.map(tool => tool.id));
const moduleTools = [];
for (const [path, manifest] of Object.entries(manifests)) {
  const {moduleId, id, order, loadPage, minimumMethods, ...entry} = manifest;
  if (moduleId !== path.split('/')[2] || !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(moduleId) ||
      !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(id) || ids.has(id) || !Number.isSafeInteger(order) ||
      !Array.isArray(minimumMethods) || minimumMethods.some(method => typeof method !== 'string') ||
      (typeof loadPage !== 'function' && !entry.workspace)) {
    throw new Error('工具模块清单无效：' + path);
  }
  ids.add(id);
  moduleTools.push({
    ...entry, id, moduleId, order, minimumMethods,
    ...(loadPage ? {Page: lazy(loadPage)} : {}),
  });
}

export const tools = [
  ...compatibilityTools.map((tool, index) => ({tool, order: index + 1})),
  ...moduleTools.map(tool => ({tool, order: tool.order})),
].sort((a, b) => a.order - b.order || (a.tool.id < b.tool.id ? -1 : 1)).map(({tool}) => tool);

export const toolById = new Map(tools.map(tool => [tool.id, tool]));
