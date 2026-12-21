# AIXKOM 本地图片处理引擎

这是从 `07-界面体验试点/[CSharp]电商主图压缩` 的 Core、Imaging、Infrastructure 和规则独立复制出的 .NET 10 命令行 worker。没有引用旧 WinUI 程序，也没有修改旧项目。SkiaSharp 负责像素及编码，OpenCV 保留主体/人脸辅助判断，Haar 模型随发布目录提供。

## 运行

```powershell
& '..\runtime\engine\Aixkom.Engine.exe' '完整路径\request.json'
```

发布为 Windows x64 self-contained，不需要目标机器安装 .NET。整个 `runtime/engine` 文件夹要一起分发，不能只复制 EXE。

请求示例：

```json
{
  "operation": "export",
  "output_dir": "E:/输出",
  "items": [{"path": "E:/商品/原图.png", "sku": "货号001", "fit_mode": "auto", "output_group": "品牌甲/春季上衣"}],
  "rule_keys": ["douyin|1比1主图|1比1主图"],
  "settings": {
    "output_mode": "both", "target_kb": 3000,
    "width": 0, "height": 0, "fit_mode": "auto", "padding": "auto",
    "unify_ratio": 0, "anchor": "center"
  },
  "watermark": {
    "enabled": true, "kind": "图片水印", "image_path": "E:/素材/logo.png",
    "text": "AIXKOM", "color": "保持原色", "trim": true, "remove_white": false,
    "width_percent": 30, "opacity": 65, "margin": 4, "angle": 0,
    "position": "右下", "tiled": false
  }
}
```

`rules_path` 可覆盖发布目录下的规则文件。规则键为 `平台code|image_type|folder_name`，也接受旧 RuleId。规则是迁移的本地预设，不代表已在线核验的平台最新要求。

输出模式：

- `platform`：每图按选中规格各输出一份；必须选择规格。始终按该规格自身 `max_file_kb` 编码，忽略全局 `target_kb`。
- `compression`：前端传空 `rule_keys`，每图一份，保持比例，使用 `target_kb` 和可选宽高限制。
- `both`：每张每个规格输出规格版及只压缩副本；只有压缩副本使用 `target_kb`。规格版按本身上限编码。

`fit_mode` 接受 auto、contain、safe_crop、center_crop；`padding` 接受 auto、solid、sample、blur、mirror。`unify_ratio` 是宽/高，0 表示关闭；`anchor` 接受 center、top_center、bottom_center、center_left、center_right、top_left、top_right、bottom_left、bottom_right。

图片/文字水印在尺寸处理之后、最终编码之前叠加。最终编码会重新校验包含水印的体积，没有先生成有损 JPEG 再二次叠水印。保持原色/纯白/纯黑、透明边裁切、去白底、透明度、九宫格、旋转、平铺均由本 worker 处理；单独水印工具由桌面端 Python 实现。

自由定位使用 `x_percent`、`y_percent` 表示水印旋转后外接框中心在可见原图内容区域内的百分比（0–100，默认 50）。渲染器传入实际绘制照片的矩形，以同一矩形计算边距、锚点和裁切。补边后的背景保持纯净，超出照片的平铺图案也在照片边缘截断。

每个 `items` 可传 `output_group`，按 `output_dir/output_group/平台/货号/规格` 分组；桌面端用它传递水印名称与图片分类备注。省略时兼容旧目录。该字段必须为普通相对路径，拒绝 `..`、绝对路径、Windows 设备名称、非法字符、尾空格/尾点和已有目录链接，避免分类写到选择的输出目录之外。

## 1.2 协议补充

- `width_percent` 按可见原图内容区域的宽度计算水印宽度，可传 `height_percent` 独立设置相对于该区域的高度。两者范围均为 0.1–100。省略高度或传 null 时保持素材宽高比，调整宽高后再旋转。
- `settings.watermark_mode` 为 `with`、`without` 或 `both`，分别生成有水印、无水印或两个版本。显式选择时优先于旧 `watermark.enabled`；省略时仍遵循旧 enabled。无水印模式不读取水印素材。
- `settings.compression_target` 为 `rules`、`kb` 或 `percent`。百分比模式用每张原图实际文件字节数乘 `target_percent / 100`，精确到字节；规格版同时受该规则上限约束，取两者更小值。这是文件体积比例，不是 JPEG 质量百分比。压缩达不到时保留实际结果并标记未达标。纯压缩保留尺寸，因此极小体积可能无法达到。
- 结果增加 `watermark_variant`（with / without）、`original_size_kb`、`target_percent`；`limit_kb` 可为小数。精确重试的 `only_tasks` 应携带 `watermark_variant`，防止同源图的另一个版本被重复执行；旧重试不含此字段时兼容匹配两种版本。
- `operation:estimate` 对输入中实际文件体积最大的一张，执行所有选中规格和版本的真实最终编码，只返回结果 metadata，不创建输出图片或目录。结果有 `estimated:true`，没有 path；此时 success 表示编码完成数量。导出与试算使用同一编码流程。预览仍只处理第一项规格和第一种水印版本。
- `settings.output_layout:"commerce_v12"` 开启新归档：`output_dir/商品图压缩/watermark.watermark_name/有水印或无水印/sku/比例目录/图片`。常规主图目录为 1比1、3比4 等；白底、导购、详情分别保留类型名称。同批附加压缩副本带 `-压缩副本` 区分；纯压缩为原尺寸或自定义比例。新归档忽略旧 item.output_group，防止重复层级。所有名称经过 Windows 安全化与冲突编号；省略 output_layout 时仍用旧目录。

试算性能：每张源图的元信息和 OpenCV 主体分析在规则与水印版本间复用；所有文件写入仅发生在 export 或 preview 操作中。桌面端可对完整请求和文件修改时间缓存试算结果。

## 输出协议

stdout 是 UTF-8 NDJSON，每行一个 JSON 对象，及时 flush。事件顺序为 started、若干 result、done。每个成功结果含：

```json
{"type":"result","source":"E:/商品/原图.png","path":"E:/输出/抖音/货号001/1比1主图/货号001_1比1主图_01.jpg","rule_key":"douyin|1比1主图|1比1主图","compression_only":false,"width":1080,"height":1080,"expected_width":1080,"expected_height":1080,"size_kb":112.5,"limit_kb":1024,"compliant":true,"warnings":[]}
```

`success` 计数表示文件成功生成；`compliant` 另行表示本地体积及尺寸条件均满足。体积达不到、编码降尺寸导致目标尺寸达不到时，仍保留产物，明确标记 `compliant:false` 和原因。详情图开启统一比例时，expected_width/height 来自实际的适配目标。此标记不是对商品内容或平台审核的合规保证。

失败结果同样为 `type:result`，含 source、rule_key、compression_only、error。请求级失败输出 error 后输出 done 并退出。退出码：0 完成，1 请求/启动失败，2 有单项失败，3 已取消。

`operation:preview` 必须单图，只渲染第一个规格/任务，传 `preview_path`；使用和导出相同的最终编码。结果路径会按真实编码调整扩展名，应读取 result.path，而非假设仍为请求的 .png。

精确重试可传：

```json
{"only_tasks":[{"source":"E:/商品/原图.png","rule_key":"douyin|1比1主图|1比1主图","compression_only":true}]}
```

该筛选在规划后、路径分配前应用。rule_key 始终为原始规格键，不含 `-只压缩`；压缩副本通过 compression_only 区分。空规格纯压缩的键固定为 `custom|压缩|压缩`。失败与成功结果共用同一身份，避免重试时重复成功的兄弟规格。

可传 `cancel_file`：该文件出现后约 100 ms 内请求取消，在安全检查点退出。强制结束进程也不会覆盖原图/已完成结果，但可能保留一个未完成的隐藏 .tmp 文件。正常失败及取消会清理当前临时文件。导出通过安全路径分配和原子保存，不覆盖既有文件。

## 构建及验证

执行 `build.ps1`，或向它提供 `-DotnetPath`。开发环境使用 .NET SDK 10.0.400。构建采用单节点，避免本机并行 MSBuild 节点启动问题。

```powershell
& '..\..\.build_venv\Scripts\python.exe' 'tests\test_integration.py'
```

测试需要 Pillow，直接运行已发布 EXE；测试目录位于 engine/tests 下并在测试后清理。覆盖抖音五规格的真实编码、纯压缩、两种输出、精确重试、坏图、文件不覆盖、路径清理、图片/文字水印、去白底透明洞、最终体积、比例定位、预览、目标尺寸检测、详情比例适配、取消和原图哈希不变。1.1 还覆盖自由中心跨图片尺寸、旋转约束、EXIF 方向、预览/导出一致及水印/分类分目录；本轮结果保存于 `tests/integration-v11.log`。

受本机网络限制，NuGet 漏洞数据源的在线检查未成功（NU1900）；包还原和发布成功。这不等同于完成依赖安全审计。
