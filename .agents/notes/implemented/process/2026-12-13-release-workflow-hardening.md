# Agent Note: 发布工作流与下载链接加固

Status: implemented

## Problem

Beta 6 草稿曾把已存在的版本标签显示为 `untagged-*`。下载说明从草稿附件 URL 生成表格，因此页面可能留有不能用于正式标签的临时链接。Windows 工作流也使用已弃用的 MINGW64 环境和运行 Node.js 20 的 GitHub Actions。

## Decision

创建 Release 草稿时要求 `gh release create --verify-tag` 确认发布目标仓库已经有远端标签。同仓库与跨仓库发布都必须先发布该标签，避免草稿自动生成的标签指向错误提交。SemVer 预发布版本同时设置 `--prerelease --latest=false`，不替换稳定版更新渠道。

下载表由发布仓库、标签和已筛选出的附件名构建 Windows、macOS、Android 的地址。草稿附件给出临时地址时，首次写表和重跑都会生成规范链接。

Checks 与 Release 使用运行 Node.js 24 的 checkout、setup-node、setup-python、upload-artifact Actions，Windows MSYS2 选择 UCRT64。两个 Rust protobuf 构建 crate 已锁定 `protoc-bin-vendored`，因此移除冗余的 `setup-protoc` 安装步骤。

## 关联笔记审计

[发布目标默认跟随仓库主分支](2026-12-12-release-target-default-branch.md)保留默认分支和 `target_commitish` 决定，本篇补充标签存在、预发布渠道与下载地址不变量。[Windows 原生 SDK 的 MSVC 与 MSYS2 工具顺序](../bug-fix/2026-12-07-windows-sdk-tool-order.md)继续持有编译器和路径优先级，本篇记录 CI 运行时迁移到 UCRT64。现有 Release 笔记只覆盖表格筛选与格式，没有处理草稿临时 URL。没有发现相同机制的活跃提案或拒绝记录。

## Alternatives considered

- 沿用 GitHub 在草稿上传后返回的附件 URL 可少传递标签数据，但 Beta 6 复现了草稿链接仍引用 `untagged-*` 的情况；以发布标签和附件名构建地址能在重跑时纠正它。
- 忽略 MINGW64 弃用警告能减少工作流改动，但会继续使用被废弃的环境；改用 UCRT64 保留 MSYS2 工具链并消除这个警告。
- 保留 `setup-protoc` 可以继续独立下载 protoc，但构建已使用 vendored 二进制，额外安装步骤既重复又引入运行 Node.js 20 的 action。

## Testing

`scripts/release-notes.test.mjs` 的 12 项测试通过，覆盖附件筛选、Android APK、DMG 顺序、重建已有表格、规范标签 URL 和 `untagged-*` 链接修复。Beta 6 原提交的 Windows 与 macOS Checks 均通过；后续工作流迁移由 PR 检查验证。Actions 版本、MSYS2 UCRT64 用法和 `protoc-bin-vendored` 依赖已检查。

## Consequences

同仓库和跨仓库 Release 都不能默默创建错误标签，预发布仍留在稳定更新渠道之外；重跑会修复而不是保留临时下载链接。跨仓库目标必须先有该版本标签。工作流减少了过时运行时和重复工具安装，同时需要跟进 GitHub Actions 的 Node 24 主版本；Windows SDK 的实际 MSVC 顺序仍由既有构建脚本负责。
