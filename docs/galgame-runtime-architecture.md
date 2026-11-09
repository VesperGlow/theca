# Galgame 运行资源架构

当前播放器保留原始 Siglus VFS 作为前台可靠路径。服务端可在后台把 ZIP、7z 或目录预处理为带版本和 SHA-256 校验的运行资源：小文件合并为资源块，大文件单独存储。发布完成前不会写入 `ready` 清单；运行资源对象只通过所属游戏的授权接口访问，并支持 HTTP Range。

启动阶段只请求引擎当前必需的原始资源。首帧提交后，播放器根据脚本实际发出的 `siglusPrefetchResources` 引用在 Worker 中限速、去重、取消并按 LRU 写入浏览器 Cache API。缓存按游戏 ID 和内容版本隔离，完整资源才会发布；损坏、过期、Range 校验失败或 Cache API 不可用时旁路回原始 VFS。运行期间不显示缓存 UI，也不要求下载整部游戏。

`?cache=off` 关闭浏览器持久缓存，`?prefetch=off` 关闭脚本预取，`?worker=off` 关闭旧版 Worker，`?runtime=off` 强制使用原始资源，`?async=on` 才启用实验性的 JSPI 异步 VFS。默认关闭 JSPI，避免改变现有引擎执行模型。`?diagnostics=1` 开启本地阶段计时，可通过 `siglusDiagnostics()` 或 `siglusExportDiagnostics()` 导出启动、网络、解压、解码、纹理提交、首帧和切场景数据。

已完成预处理的 Siglus ZIP 可用 `scripts/siglus/promote-runtime.py` 替换为 `.rvgame` 正式运行源（默认只校验，`--apply` 才更新）。工具逐个校验运行对象和资源范围的 SHA-256、CRC 及完整性，原子更新同一文件记录，保留游戏 ID、链接、密钥配置和存档身份；原 ZIP 进入现有对象清理队列。带分享或被多个游戏引用的源会拒绝替换。

`.rvgame` 是绑定服务端运行对象的 JSON 索引，不是包含素材的可移植单文件包。启动直接读取该索引及资源块，不再读取 ZIP 或依赖可丢弃的预处理清单。此时 `runtime=off` 仍使用正式运行源；`cache=off`、`prefetch=off`、`worker=off` 保持可用。正式运行源不允许再次作为压缩包预处理，损坏时明确报错。

服务端预处理状态仅显示在游戏库管理页。Windows 实机验收使用 `scripts/siglus/windows-runtime-acceptance.ps1`，它运行真实游戏首帧截图和连续剧情推进测试；开发机的软件渲染结果不替代实机结论。
