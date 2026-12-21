本目录保留 AIXKOM 电商工具箱使用的第三方许可证与版权声明。

总览：软件根目录 THIRD_PARTY_NOTICES.txt
来源及文件校验值：SOURCES.json

npm/：已安装 npm 依赖及构建依赖的原文与 package-attribution.json。
python/：Python 桌面、图片处理和打包工具依赖的原文。
nuget/：主图引擎依赖、.NET 和 WebView2 SDK 的包声明。
upstream/：为缺少许可证原文的包补充官方上游文本。

原始许可证文本未改写。个别 npm 平台包沿用同版本上游包的许可，补充文件以
LICENSE-upstream.txt 或 LICENSE-package-family.txt 命名；来源在索引中注明。
proxy_tools 包的元数据许可字段与源码/上游原文不同，已在总览中特别说明。

该目录包括构建时依赖，不能据此推断每个组件都已进入最终二进制；也不能据此
认定发布包已完成依赖、窗口或各系统版本的实机验证。重新构建并变更依赖版本
时，请更新本目录，分发时保留这些原始声明。
