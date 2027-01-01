#!/usr/bin/env python3
"""Generate the small native shell project and its XCUITest target."""
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROJECT = ROOT / "mobile/ios/VNTRemote.xcodeproj"
objects = {}


def identity(label):
    return hashlib.sha1(label.encode()).hexdigest()[:24].upper()


def add(label, isa, **fields):
    key = identity(label)
    objects[key] = dict(isa=isa, **fields)
    return key


def encode(value, depth=0):
    pad = "  " * depth
    if isinstance(value, dict):
        return "{\n" + "".join("  " + pad + json.dumps(k) + " = " + encode(v, depth + 1) + ";\n" for k, v in value.items()) + pad + "}"
    if isinstance(value, list):
        return "(\n" + "".join("  " + pad + encode(v, depth + 1) + ",\n" for v in value) + pad + ")"
    if isinstance(value, int):
        return str(value)
    return json.dumps(value)


def main():
    swift = ["AppDelegate.swift", "MobileViewController.swift", "NativeSession.swift", "NativeVideoRenderer.swift"]
    source_refs = [add("source/" + n, "PBXFileReference", lastKnownFileType="sourcecode.swift", path=n, sourceTree="<group>") for n in swift]
    source_files = [add("compile/" + n, "PBXBuildFile", fileRef=ref) for n, ref in zip(swift, source_refs)]
    test_ref = add("test source", "PBXFileReference", lastKnownFileType="sourcecode.swift", path="MobileUiTests.swift", sourceTree="<group>")
    test_file = add("test compile", "PBXBuildFile", fileRef=test_ref)
    clipboard_ref = add("clipboard fixture source", "PBXFileReference", lastKnownFileType="sourcecode.swift", path="ClipboardFixture.swift", sourceTree="<group>")
    clipboard_file = add("clipboard fixture compile", "PBXBuildFile", fileRef=clipboard_ref)
    asset_ref = add("assets", "PBXFileReference", lastKnownFileType="folder", name="mobile-ui", path="../../dist/mobile-ui", sourceTree="<group>")
    assets = add("copy assets", "PBXBuildFile", fileRef=asset_ref)
    app_product = add("app product", "PBXFileReference", explicitFileType="wrapper.application", includeInIndex=0, path="VNTRemote.app", sourceTree="BUILT_PRODUCTS_DIR")
    test_product = add("test product", "PBXFileReference", explicitFileType="wrapper.cfbundle", includeInIndex=0, path="VNTMobileUITests.xctest", sourceTree="BUILT_PRODUCTS_DIR")
    clipboard_product = add("clipboard fixture product", "PBXFileReference", explicitFileType="wrapper.application", includeInIndex=0, path="VNTClipboardFixture.app", sourceTree="BUILT_PRODUCTS_DIR")
    source_group = add("sources", "PBXGroup", children=source_refs, path="Sources", sourceTree="<group>")
    test_group = add("tests", "PBXGroup", children=[test_ref, clipboard_ref], path="Tests", sourceTree="<group>")
    products = add("products", "PBXGroup", children=[app_product, test_product, clipboard_product], name="Products", sourceTree="<group>")
    group = add("root group", "PBXGroup", children=[source_group, test_group, asset_ref, products], sourceTree="<group>")
    common = dict(SDKROOT="iphoneos", IPHONEOS_DEPLOYMENT_TARGET="17.0", SWIFT_VERSION="5.0", CLANG_ENABLE_MODULES="YES", TARGETED_DEVICE_FAMILY="1,2", CODE_SIGN_STYLE="Automatic")
    project_configs = []
    app_configs = []
    test_configs = []
    clipboard_configs = []
    for mode in ["Debug", "Release"]:
        settings = dict(common, SWIFT_OPTIMIZATION_LEVEL="-Onone" if mode == "Debug" else "-O", DEBUG_INFORMATION_FORMAT="dwarf")
        if mode == "Debug":
            settings.update(SWIFT_ACTIVE_COMPILATION_CONDITIONS="DEBUG", ENABLE_TESTABILITY="YES", ONLY_ACTIVE_ARCH="YES")
        project_configs.append(add("project " + mode, "XCBuildConfiguration", buildSettings=settings, name=mode))
        version = json.loads((ROOT / "package.json").read_text())["version"]
        native = dict(PRODUCT_BUNDLE_IDENTIFIER="com.rustvnt.remote.sharedqa" if mode == "Debug" else "com.rustvnt.remote", VNT_DISPLAY_NAME="VNT Remote QA" if mode == "Debug" else "VNT Remote", MARKETING_VERSION=version, CURRENT_PROJECT_VERSION="5", PRODUCT_NAME="VNTRemote", PRODUCT_MODULE_NAME="VNTRemote", INFOPLIST_FILE="Info.plist", SWIFT_OBJC_BRIDGING_HEADER="include/vnt_mobile.h", ENABLE_USER_SCRIPT_SANDBOXING="NO", VNT_RUST_CARGO="cargo")
        native["LIBRARY_SEARCH_PATHS"] = ["$(inherited)", "$(BUILT_PRODUCTS_DIR)/vnt-rust"]
        native["CODE_SIGN_ENTITLEMENTS"] = "VNTRemote.entitlements"
        native["OTHER_LDFLAGS"] = ["$(inherited)", "-lvnt_remote_ios", "-lresolv"] + [flag for framework in ["UIKit", "WebKit", "AVFoundation", "VideoToolbox", "CoreMedia", "CoreVideo", "AudioToolbox", "QuartzCore", "Security", "SystemConfiguration", "CoreFoundation"] for flag in ["-framework", framework]]
        app_configs.append(add("app " + mode, "XCBuildConfiguration", buildSettings=native, name=mode))
        test_configs.append(add("tests " + mode, "XCBuildConfiguration", buildSettings=dict(PRODUCT_BUNDLE_IDENTIFIER="com.rustvnt.remote.sharedqa.uitests", PRODUCT_NAME="VNTMobileUITests", GENERATE_INFOPLIST_FILE="YES", TEST_TARGET_NAME="VNTRemote"), name=mode))
        clipboard_configs.append(add("clipboard fixture " + mode, "XCBuildConfiguration", buildSettings=dict(PRODUCT_BUNDLE_IDENTIFIER="com.rustvnt.remote.clipboardqa", PRODUCT_NAME="VNTClipboardFixture", GENERATE_INFOPLIST_FILE="YES", INFOPLIST_KEY_UIApplicationSceneManifest_Generation="YES", INFOPLIST_KEY_UILaunchScreen_Generation="YES"), name=mode))
    def configs(label, values):
        return add(label, "XCConfigurationList", buildConfigurations=values, defaultConfigurationIsVisible=0, defaultConfigurationName="Debug")
    script = 'set -eu\nexport PATH="$(dirname "$VNT_RUST_CARGO"):$HOME/.cargo/bin:$PATH"\n/bin/sh "$SRCROOT/../../scripts/build-ios-core.sh"\n'
    core = add("build core", "PBXShellScriptBuildPhase", alwaysOutOfDate=1, buildActionMask=2147483647, files=[], inputPaths=[], outputPaths=[], name="Build shared Rust core", runOnlyForDeploymentPostprocessing=0, shellPath="/bin/sh", shellScript=script)
    source_phase = add("sources phase", "PBXSourcesBuildPhase", buildActionMask=2147483647, files=source_files, runOnlyForDeploymentPostprocessing=0)
    framework_phase = add("framework phase", "PBXFrameworksBuildPhase", buildActionMask=2147483647, files=[], runOnlyForDeploymentPostprocessing=0)
    resource_phase = add("resource phase", "PBXResourcesBuildPhase", buildActionMask=2147483647, files=[assets], runOnlyForDeploymentPostprocessing=0)
    app = add("app target", "PBXNativeTarget", buildConfigurationList=configs("app configurations", app_configs), buildPhases=[core, source_phase, framework_phase, resource_phase], buildRules=[], dependencies=[], name="VNTRemote", productName="VNTRemote", productReference=app_product, productType="com.apple.product-type.application")
    proxy = add("app proxy", "PBXContainerItemProxy", containerPortal=identity("project"), proxyType=1, remoteGlobalIDString=app, remoteInfo="VNTRemote")
    dependency = add("test dependency", "PBXTargetDependency", target=app, targetProxy=proxy)
    test_sources = add("test source phase", "PBXSourcesBuildPhase", buildActionMask=2147483647, files=[test_file], runOnlyForDeploymentPostprocessing=0)
    test_frameworks = add("test framework phase", "PBXFrameworksBuildPhase", buildActionMask=2147483647, files=[], runOnlyForDeploymentPostprocessing=0)
    tests = add("test target", "PBXNativeTarget", buildConfigurationList=configs("test configurations", test_configs), buildPhases=[test_sources, test_frameworks], buildRules=[], dependencies=[dependency], name="VNTMobileUITests", productName="VNTMobileUITests", productReference=test_product, productType="com.apple.product-type.bundle.ui-testing")
    clipboard_sources = add("clipboard fixture sources", "PBXSourcesBuildPhase", buildActionMask=2147483647, files=[clipboard_file], runOnlyForDeploymentPostprocessing=0)
    clipboard = add("clipboard fixture target", "PBXNativeTarget", buildConfigurationList=configs("clipboard fixture configurations", clipboard_configs), buildPhases=[clipboard_sources], buildRules=[], dependencies=[], name="VNTClipboardFixture", productName="VNTClipboardFixture", productReference=clipboard_product, productType="com.apple.product-type.application")
    project = add("project", "PBXProject", attributes=dict(LastUpgradeCheck="2730", TargetAttributes={app:dict(CreatedOnToolsVersion="27.3"), tests:dict(CreatedOnToolsVersion="27.3", TestTargetID=app), clipboard:dict(CreatedOnToolsVersion="27.3")}), buildConfigurationList=configs("project configurations", project_configs), compatibilityVersion="Xcode 14.0", developmentRegion="en", knownRegions=["en", "Base"], mainGroup=group, productRefGroup=products, projectDirPath="", projectRoot="", targets=[app, tests, clipboard])
    PROJECT.mkdir(parents=True, exist_ok=True)
    (PROJECT / "project.pbxproj").write_text("// !$*UTF8*$!\n" + encode(dict(archiveVersion=1, classes={}, objectVersion=56, objects=objects, rootObject=project)) + "\n", encoding="utf-8")
    def reference(target, name, product):
        return f'<BuildableReference BuildableIdentifier="primary" BlueprintIdentifier="{target}" BuildableName="{product}" BlueprintName="{name}" ReferencedContainer="container:VNTRemote.xcodeproj"/>'
    app_ref=reference(app,"VNTRemote","VNTRemote.app")
    test_ref=reference(tests,"VNTMobileUITests","VNTMobileUITests.xctest")
    clipboard_ref=reference(clipboard,"VNTClipboardFixture","VNTClipboardFixture.app")
    scheme=f'''<?xml version="1.0" encoding="UTF-8"?>
<Scheme LastUpgradeVersion="2730" version="1.3">
  <BuildAction parallelizeBuildables="YES" buildImplicitDependencies="YES"><BuildActionEntries>
    <BuildActionEntry buildForTesting="YES" buildForRunning="YES" buildForProfiling="YES" buildForArchiving="YES" buildForAnalyzing="YES">{app_ref}</BuildActionEntry>
    <BuildActionEntry buildForTesting="YES" buildForRunning="NO" buildForProfiling="NO" buildForArchiving="NO" buildForAnalyzing="YES">{test_ref}</BuildActionEntry>
    <BuildActionEntry buildForTesting="YES" buildForRunning="NO" buildForProfiling="NO" buildForArchiving="NO" buildForAnalyzing="YES">{clipboard_ref}</BuildActionEntry>
  </BuildActionEntries></BuildAction>
  <TestAction buildConfiguration="Debug" selectedDebuggerIdentifier="Xcode.DebuggerFoundation.Debugger.LLDB" selectedLauncherIdentifier="Xcode.IDEFoundation.Launcher.LLDB" shouldUseLaunchSchemeArgsEnv="YES"><Testables><TestableReference skipped="NO">{test_ref}</TestableReference></Testables><MacroExpansion>{app_ref}</MacroExpansion></TestAction>
  <LaunchAction buildConfiguration="Debug" selectedDebuggerIdentifier="Xcode.DebuggerFoundation.Debugger.LLDB" selectedLauncherIdentifier="Xcode.IDEFoundation.Launcher.LLDB" launchStyle="0" useCustomWorkingDirectory="NO" ignoresPersistentStateOnLaunch="NO" debugDocumentVersioning="YES" allowLocationSimulation="YES"><BuildableProductRunnable runnableDebuggingMode="0">{app_ref}</BuildableProductRunnable></LaunchAction>
  <ProfileAction buildConfiguration="Release" shouldUseLaunchSchemeArgsEnv="YES" savedToolIdentifier="" useCustomWorkingDirectory="NO" debugDocumentVersioning="YES"><BuildableProductRunnable runnableDebuggingMode="0">{app_ref}</BuildableProductRunnable></ProfileAction>
  <AnalyzeAction buildConfiguration="Debug"/><ArchiveAction buildConfiguration="Release" revealArchiveInOrganizer="YES"/>
</Scheme>
'''
    folder=PROJECT/"xcshareddata/xcschemes";folder.mkdir(parents=True,exist_ok=True)
    (folder/"VNTRemote.xcscheme").write_text(scheme,encoding="utf-8")
    print(PROJECT)


if __name__ == "__main__":
    main()
