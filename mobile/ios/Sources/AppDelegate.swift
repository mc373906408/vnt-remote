import UIKit

@main
final class AppDelegate:UIResponder,UIApplicationDelegate {
    func application(_ application:UIApplication,didFinishLaunchingWithOptions options:[UIApplication.LaunchOptionsKey:Any]?)->Bool {
        return true
    }
    func application(_ application:UIApplication,configurationForConnecting session:UISceneSession,options:UIScene.ConnectionOptions)->UISceneConfiguration {
        let configuration=UISceneConfiguration(name:"Main Configuration",sessionRole:session.role)
        configuration.sceneClass=UIWindowScene.self
        configuration.delegateClass=SceneDelegate.self
        return configuration
    }
}

final class SceneDelegate:UIResponder,UIWindowSceneDelegate {
    var window:UIWindow?
    func scene(_ scene:UIScene,willConnectTo session:UISceneSession,options:UIScene.ConnectionOptions) {
        guard let scene=scene as? UIWindowScene else{return}
        let window=UIWindow(windowScene:scene)
        window.rootViewController=MobileViewController();window.makeKeyAndVisible();self.window=window
    }
    func sceneDidBecomeActive(_ scene:UIScene) {(window?.rootViewController as? MobileViewController)?.setForeground(true)}
    func sceneWillResignActive(_ scene:UIScene) {(window?.rootViewController as? MobileViewController)?.setForeground(false)}
}
