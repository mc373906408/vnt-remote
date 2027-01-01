import UIKit

// Built only for UI testing. This is a separate application and pasteboard origin.
@main final class ClipboardFixtureApp:UIResponder,UIApplicationDelegate {
    func application(_ application:UIApplication,configurationForConnecting session:UISceneSession,options:UIScene.ConnectionOptions)->UISceneConfiguration {
        let configuration=UISceneConfiguration(name:"Clipboard QA",sessionRole:session.role)
        configuration.delegateClass=ClipboardFixtureScene.self;return configuration
    }
}
final class ClipboardFixtureScene:UIResponder,UIWindowSceneDelegate {
    var window:UIWindow?
    func scene(_ scene:UIScene,willConnectTo session:UISceneSession,options:UIScene.ConnectionOptions) {
        guard let scene=scene as? UIWindowScene else{return}
        let window=UIWindow(windowScene:scene);window.rootViewController=ClipboardFixtureController()
        self.window=window;window.makeKeyAndVisible()
    }
}
private final class ClipboardReadback:UIView {
    private let label=UILabel()
    var text:String="" {didSet{label.text=text;accessibilityValue=text}}
    var received:(()->Void)?
    override init(frame:CGRect) {
        super.init(frame:frame)
        pasteConfiguration=UIPasteConfiguration(forAccepting:NSString.self)
        isAccessibilityElement=true;accessibilityValue=""
        label.numberOfLines=0;label.font = .preferredFont(forTextStyle:.body);label.translatesAutoresizingMaskIntoConstraints=false
        addSubview(label)
        NSLayoutConstraint.activate([label.leadingAnchor.constraint(equalTo:leadingAnchor),label.trailingAnchor.constraint(equalTo:trailingAnchor),label.topAnchor.constraint(equalTo:topAnchor),label.bottomAnchor.constraint(lessThanOrEqualTo:bottomAnchor)])
    }
    required init?(coder:NSCoder) {fatalError("init(coder:) has not been implemented")}
    override func paste(itemProviders:[NSItemProvider]) {
        guard let provider=itemProviders.first(where:{$0.canLoadObject(ofClass:NSString.self)}) else{return}
        _ = provider.loadObject(ofClass:NSString.self) { [weak self] value,_ in
            DispatchQueue.main.async {
                guard let self,let text=value as? String else{return}
                self.text=text;self.received?()
            }
        }
    }
}
private final class ClipboardFixtureController:UIViewController {
    private let readback=ClipboardReadback()
    private let count=UILabel()
    private let writeStatus=UILabel()
    private var receipts=0
    private var writes=0
    private func copyText(_ text:String) {
        readback.text=""
        let pasteboard=UIPasteboard.general,before=pasteboard.changeCount
        pasteboard.string=text;writes+=1
        writeStatus.text="writes=\(writes) matches=\(pasteboard.string==text) before=\(before) after=\(pasteboard.changeCount) length=\(text.count) active=\(UIApplication.shared.applicationState == .active)"
    }
    override func viewDidLoad() {
        super.viewDidLoad();view.backgroundColor = .systemBackground
        readback.accessibilityIdentifier="clipboard-readback"
        readback.heightAnchor.constraint(equalToConstant:180).isActive=true
        count.text="0";count.accessibilityIdentifier="clipboard-read-count"
        writeStatus.text="writes=0";writeStatus.accessibilityIdentifier="clipboard-write-status";writeStatus.numberOfLines=0
        readback.received={ [weak self] in guard let self else{return};self.receipts+=1;self.count.text=String(self.receipts) }
        let configuration=UIPasteControl.Configuration();configuration.displayMode = .iconAndLabel
        configuration.baseBackgroundColor = .systemBlue;configuration.baseForegroundColor = .white;configuration.cornerStyle = .capsule
        let paste=UIPasteControl(configuration:configuration);paste.target=readback;paste.accessibilityIdentifier="clipboard-read"
        paste.widthAnchor.constraint(equalToConstant:180).isActive=true
        paste.heightAnchor.constraint(equalToConstant:48).isActive=true
        let stack=UIStackView();stack.axis = .vertical;stack.spacing=18;stack.alignment = .center;stack.translatesAutoresizingMaskIntoConstraints=false
        func button(_ title:String,_ id:String,_ action:@escaping()->Void) {
            let button=UIButton(type:.system);button.setTitle(title,for:.normal);button.accessibilityIdentifier=id
            button.addAction(UIAction { _ in action() },for:.touchUpInside);stack.addArrangedSubview(button)
        }
        button("复制测试文本","clipboard-seed") { [weak self] in
            self?.copyText(ProcessInfo.processInfo.environment["VNT_CLIPBOARD_TEXT"] ?? "")
        }
        button("复制本地标记","clipboard-marker") { [weak self] in
            self?.copyText("keep-local-until-requested")
        }
        button("恢复原始文本","clipboard-restore") { [weak self] in
            let encoded=ProcessInfo.processInfo.environment["VNT_CLIPBOARD_ORIGINAL"] ?? ""
            self?.copyText(Data(base64Encoded:encoded).flatMap {String(data:$0,encoding:.utf8)} ?? "")
        }
        button("清除读回结果","clipboard-clear-readback") { [weak self] in self?.readback.text="" }
        stack.addArrangedSubview(paste);stack.addArrangedSubview(readback);stack.addArrangedSubview(count);stack.addArrangedSubview(writeStatus);view.addSubview(stack)
        readback.widthAnchor.constraint(equalTo:stack.widthAnchor).isActive=true
        NSLayoutConstraint.activate([stack.leadingAnchor.constraint(equalTo:view.safeAreaLayoutGuide.leadingAnchor,constant:24),stack.trailingAnchor.constraint(equalTo:view.safeAreaLayoutGuide.trailingAnchor,constant:-24),stack.topAnchor.constraint(equalTo:view.safeAreaLayoutGuide.topAnchor,constant:24)])
    }
}
