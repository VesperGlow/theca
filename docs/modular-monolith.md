# Revaro 模块化单体

## 边界与实施顺序

Revaro 保留一个 workspace、Git 仓库、后端进程、前端及容器部署。`revaro.db`、认证 Cookie、对象根目录、所有现有 HTTP URL 和存档命名空间保持不变；本次不迁移、重写或删除业务数据。

| 模块 | 职责 | 对外接口 |
| --- | --- | --- |
| files | 文件/目录、上传下载、回收站、文本编辑、版本、分享 | 路由及 `service` 文件查询/读取接口 |
| images | 图片浏览、图片解码和缩放 | 缩略图生成接口、前端图片视图 |
| music | 音频元数据、字幕章节、播放队列与会话 | 模块路由、前端音频播放器 |
| videos | 视频元数据、播放与进度 | 模块路由、前端视频播放器 |
| books | EPUB/TXT、阅读进度、书籍堆叠 | 模块路由、封面读取接口、前端阅读器 |
| luneri | 游戏库、游戏资源、分享播放器、版本化云存档与重置 | 模块路由、core/luneri 分享契约；内部 engine 注册表 |

共享平台保留认证、配置、数据库连接/历史迁移、对象存储、缓存、传输/Range、安全中间件和静态服务。`services` 中的 catalog 提供跨内容类型的收藏、集合与查询；media 提供有界解码、etag 元数据缓存及封面/缩略图派发；playback 提供音视频共用的进度同步。它们是进程内函数，没有网络服务或额外数据库。

功能模块只通过其他模块 facade 导出的接口交互，不能导入对方的私有 handlers。模块内部实现不从 crate 根重新导出。共享查询的关联表只用于读取/聚合，功能写入由所属模块执行；历史 migration 仍由唯一数据库入口按原编号事务执行。文件删除的既有 FK/trigger 清理语义保持不变。

先恢复上一轮退役前的完整功能，随后移动业务代码、提取显式接口、引入引擎注册表，再运行完整 Rust/WASM、传输、浏览器和真实快照兼容验收。移动代码优先，不添加插件框架、服务总线或通用 repository 抽象。

## Luneri 备份

`/home/gateway/project/luneri` 保留上一轮独立应用的代码、引擎、迁移工具、生产/本机只读快照、对象副本和校验清单，仅作为参考与备份。它不是 Revaro 的构建/运行依赖，不再作为独立应用部署或继续推送独立仓库。原始游戏和存档未删除。开发机的旧独立验证服务已停止。

## 代码位置与扩展

- `crates/revaro-server/src/modules/{files,images,music,videos,books,luneri}/`：模块 facade 和私有业务实现；`router.rs` 只负责统一组合与中间件。
- `crates/revaro-web/src/modules/`：对应的视图/控制器。书籍分组也归 books；共享壳层和 UI 基元留在 `components/`，对话框焦点与文件名格式化不依赖音乐或图片模块。
- `crates/revaro-web/src/api/{files,books,music,videos,luneri}.rs`：模块类型化 HTTP 客户端；认证、传输与通用 catalog/progress 客户端继续共用。
- `crates/revaro-core/src/luneri/`：游戏契约及 `engines/{kirikiri,siglus}.rs` 适配描述。服务器入口验证、播放器选择、管理界面使用同一注册表。`galgame` 类型路径作为兼容导出保留。
- `static/galgame/{kirikiri2,siglus}/` 与 `scripts/{kirikiri,siglus}/`：原 WASM、播放器、兼容补丁和许可证，保持 URL 与 ABI。新引擎需新增描述、实现独立 player adapter、注册静态资源允许列表；若已有 SQLite CHECK 约束限制引擎名，再追加前向迁移，不改历史迁移。

跨模块的少量协作保留明确语义：files 管理分享链接的 token/过期/撤销，Luneri 提供游戏分享配置与源文件验证；shared playback 在同一 SQLite 事务内保存音视频进度和音乐队列，音乐路由只调用其共享事务接口，避免 playback 反向导入 music。catalog 只通过 books 的进度补全接口读取旧阅读锚点。媒体服务负责缩略图路由和文件类型校验，images 只负责图片解码/缩放，EPUB 封面由 media 调度 books 的读取接口。

现有 `cargo xtask check`、`cargo xtask build`、Dockerfile 和 Compose 保持单一入口。没有新增进程、网络依赖、环境变量或数据库。此次只在开发机验证，不切换生产服务；正式部署仍按 AGENTS.md 留存当前镜像、配置、数据库和对象备份并核对目标架构。

## 本轮验收（2026-11-06）

| 检查 | 结果 |
| --- | --- |
| `cargo xtask check` | 格式、Clippy（warnings 为错误）、567 项 native 测试、WASM 检查通过 |
| `cargo xtask build` | release 后端与前端发布包构建通过 |
| 引擎与传输脚本 | 53 项 Node 测试、4 项 Python ABI/解码补丁审计通过 |
| 统一生产容器 | 开发机构建 `localhost/revaro:modular-20261106`，架构 `linux/amd64`；只读根文件系统、独立测试卷、健康/就绪检查与登录通过 |
| 综合浏览器回归 | 最终容器上 30 项通过：文件/媒体/阅读、内容库、共享导航、播放进度、游戏管理/分享/重置 |
| 真实快照浏览器验收 | 最终 release 程序上 2 项通过：5 个原游戏启动、全部 10 份云存档读取与哈希、ZIP/目录 Range、跨源隔离 |
| 数据完整性 | 4292 个对象、23,497,005,793 字节；源与副本的大小和 SHA-256 均匹配原清单，副本没有硬链接；业务表与 26 份 migration 记录逐行一致；SQLite 完整性和外键检查通过 |

真实数据仅从 `luneri/runtime/main/` 通过 SQLite backup API 和独立对象复制到 `revaro/data/modular-monolith-real/` 验证。验收前后报告分别保存在该目录的 `baseline-verification.json` 和 `post-validation-verification.json`，浏览器截图保存在 `release-validation/`。这些数据、凭据及测试产物不进入 Git。原始游戏压缩包、Luneri 备份及生产数据均保留。

新增集成测试验证所有功能模块使用同一身份与文件树、未登录拒绝访问、退出登录统一失效、删除游戏登记不删除原文件。EPUB 浏览器用例原先固定某一字体环境下的翻页百分比；旧镜像也复现同一失败，现改为核对前进后的阅读锚点、显示与持久化百分比一致、等待后稳定，并保留目录跳转、重排与重新打开验收。

真实游戏验收范围是引擎启动、资源访问与已有云存档兼容，未覆盖完整通关。没有修改原 WASM、引擎补丁、历史迁移、认证命名或存储布局。后续部署继续使用原 Revaro 数据卷，不需要从独立 Luneri 目录导入生产数据。

## 最终架构审计（2026-11-06）

最终审计只修复了已经确认的边界问题，没有重写业务流程或变更数据格式。后端六个功能模块的依赖方向为：`books -> files`、`luneri -> files`、`music -> files`；images 和 videos 只依赖平台与 media 服务。media 作为进程内协调服务统一提供缩略图路由、媒体文件校验和 EPUB 封面派发，images 不再注册 media 路由或导入 media，也不再直接读取 books。playback 负责媒体进度和音乐会话的共享事务实现，music 保留会话路由和音乐业务，因而不存在 `music <-> playback` 环。文件分享使用 `revaro_core::luneri::sharing` 的纯策略契约，files 只持有 token、过期和持久化职责；Luneri 不再被 files 导入。

前端将媒体类型派发和共享壳层的协调放入 composition layer；图片交互及音视频播放器分别留在所属模块，六个 feature module 之间没有循环依赖。图片模块只提供 `ImagePreview`，音频和视频播放器由组合层装配；文件分享入口和服务端验证都从同一个引擎注册表读取，新增引擎的主要工作在 Luneri 引擎适配及其播放器资源内；安全静态资源允许列表和数据库引擎约束仍需按上一节显式注册。`scripts/check-module-boundaries.py` 会在 CI 中检查 feature facade、跨模块边和依赖环；后端检查包含 services，前端会沿共享组件追踪到下一个业务模块；topbar 与上传控制器等同一业务模块的回调组合不算跨业务模块循环。它是源码级防护，Rust 可见性与人工审计仍是接口边界的依据。组合层允许协调多个模块，但业务模块不能导入其他模块的私有实现。

常规新增功能可以主要修改对应模块的服务端实现、类型化 API 和前端视图；新增模块只在路由和页面装配入口注册。需要跨类型聚合、共享进度事务或数据库结构变更时，才修改对应的 services、契约或追加 migration。保留共享认证、连接池、存储、缓存和传输，未引入插件容器、事件总线或通用 repository。

Docker 的 rust-build 阶段重新复制真实 workspace manifest，避免 cargo-chef 的临时 manifest 把镜像内 crate 版本降为 `0.0.1`。本轮 `cargo xtask check`（格式、Clippy、native 测试和 WASM 检查）、release 构建、53 项 Node 测试、4 项 Python 引擎审计和模块边界脚本均通过。生产镜像在开发机重新构建并检查为 `linux/amd64`，统一 Compose、只读根文件系统、健康检查和单进程部署配置保持一致。

数据验收仍使用独立副本，不修改原始游戏文件：5 个游戏、10 份云存档、4292 个对象和 23,497,005,793 字节逐项校验通过，SQLite integrity/foreign-key 检查通过，副本对象为独立复制。release 浏览器回归 30 项和真实数据兼容验收 2 项通过；原始 Luneri 目录及回滚镜像均保留。

因此当前提交具备上线候选条件，可以作为统一 Revaro 模块化单体镜像进入生产切换评审。尚未执行生产切换；切换前仍必须按 `AGENTS.md` 保留当前镜像、配置、SQLite 数据库和对象存储的回滚备份，并确认目标主机为 `linux/amd64`。
