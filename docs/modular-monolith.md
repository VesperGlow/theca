# Theca 模块化单体

## 模块边界与职责

Theca 保留一个 workspace、Git 仓库、后端进程、前端及容器部署。`theca.db`、认证 Cookie、对象根目录与所有现有 HTTP URL 保持一致。

| 模块 | 职责 | 对外接口 |
| --- | --- | --- |
| files | 文件/目录、上传下载、回收站、文本编辑、版本、分享 | 路由及 `service` 文件查询/读取接口 |
| images | 图片浏览、图片解码和缩放 | 缩略图生成接口、前端图片视图 |
| music | 音频元数据、字幕章节、播放队列与会话 | 模块路由、前端音频播放器 |
| videos | 视频元数据、播放与进度 | 模块路由、前端视频播放器 |
| books | EPUB/TXT、阅读进度、书籍堆叠 | 模块路由、封面读取接口、前端阅读器 |

共享平台保留认证、配置、数据库连接/历史迁移、对象存储、缓存、传输/Range、安全中间件和静态服务。`services` 中的 catalog 提供跨内容类型的收藏、集合与查询；media 提供有界解码、etag 元数据缓存及封面/缩略图派发；playback 提供音视频共用的进度同步。它们是进程内函数，没有网络服务或额外数据库。

功能模块只通过其他模块 facade 导出的接口交互，不能导入对方的私有 handlers。模块内部实现不从 crate 根重新导出。共享查询的关联表只用于读取/聚合，功能写入由所属模块执行；历史 migration 仍由唯一数据库入口按原编号事务执行。文件删除的既有 FK/trigger 清理语义保持不变。

## 代码位置与依赖方向

- `crates/theca-server/src/modules/{files,images,music,videos,books}/`：模块 facade 和私有业务实现；`router.rs` 只负责统一组合与中间件。
- `crates/theca-web/src/modules/`：对应的视图/控制器。书籍分组也归 books；共享壳层和 UI 基元留在 `components/`。
- `crates/theca-web/src/api/{files,books,music,videos}.rs`：模块类型化 HTTP 客户端；认证、传输与通用 catalog/progress 客户端继续共用。

后端五个功能模块的依赖方向为：`books -> files`、`music -> files`；`images` 和 `videos` 只依赖平台与 `media` 服务。`media` 作为进程内协调服务统一提供缩略图路由、媒体文件校验和 EPUB 封面派发；`playback` 负责媒体进度和音乐会话的共享事务实现。

前端将媒体类型派发和共享壳层的协调放入 composition layer；五个 feature module 之间没有循环依赖。`scripts/check-module-boundaries.py` 会在 CI 中检查 feature facade、跨模块边和依赖环。
