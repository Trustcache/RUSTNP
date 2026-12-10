import UIKit
import WebKit
import os.log

private let ssoLog = OSLog(subsystem: "com.apprewrite.npgo", category: "NPGoSSO")

private enum SsoScripts {
    static let siteUrl = "https://osapps.np.edu.sg/NPGo/"
    static let siteHost = "osapps.np.edu.sg"
    static let callbackPrefix = "com.apprewrite.npgo://"
    static let originalCallbackPrefix = "sg.edu.np.npgo://"
    static let authProbeAttempts = 16
    static let authProbeDelay: TimeInterval = 0.5
    static let authProbeSettleAttempts = 2
    static let silentTimeout: TimeInterval = 30.0

    static let nameScript = """
    (function(){
      var t = document.body && document.body.innerText ? document.body.innerText : '';
      var m = t.match(/Hello,\\s*([^\\n\\r]+)/i);
      var n = m ? m[1].trim() : '';
      var login = t.toLowerCase().indexOf('login with email') >= 0;
      return JSON.stringify({name: n, login: login});
    })()
    """

    static let autoClickScript = """
    (function(){
      var t = 'login with email';
      var e = document.querySelectorAll('button,a,input[type=submit],[role=button]');
      for (var i = 0; i < e.length; i++) {
        var x = e[i];
        var s = ((x.innerText || '') + ' ' + (x.value || '') + ' ' + (x.textContent || '')).toLowerCase();
        if (s.indexOf(t) >= 0) { x.click(); return 'clicked'; }
      }
      return 'waiting';
    })()
    """

    static let needsUserScript = """
    (function(){
      var s = 'input[type=password],input[name=loginfmt],input[type=email],#tilesHolder,[data-test-id=accountTile],#otc,input[name=otc]';
      var n = document.querySelectorAll(s);
      for (var i = 0; i < n.length; i++) {
        var e = n[i];
        if (e.offsetWidth > 0 || e.offsetHeight > 0 || e.getClientRects().length > 0) return true;
      }
      return false;
    })()
    """
}

private struct AuthProbe {
    let name: String?
    let loginPrompt: Bool
}

private func parseAuthProbe(_ raw: Any?) -> AuthProbe {
    guard let text = raw as? String,
          let data = text.data(using: .utf8),
          let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        return AuthProbe(name: nil, loginPrompt: false)
    }
    let rawName = (obj["name"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    let validName: String? = (!rawName.isEmpty && rawName.count <= 80 && !rawName.hasPrefix("<")
        && !rawName.contains("\n") && !rawName.contains("\r")) ? rawName : nil
    let loginPrompt = obj["login"] as? Bool ?? false
    return AuthProbe(name: validName, loginPrompt: loginPrompt)
}

private func isWebUrl(_ url: String?) -> Bool {
    guard let url else { return false }
    return url.hasPrefix("https://") || url.hasPrefix("http://")
}

private func isCallbackUrl(_ url: String?) -> Bool {
    guard let url else { return false }
    return url.hasPrefix(SsoScripts.callbackPrefix) || url.hasPrefix(SsoScripts.originalCallbackPrefix)
}

private func isNpgoSite(_ urlString: String?) -> Bool {
    guard let urlString, let url = URL(string: urlString),
          url.scheme?.lowercased() == "https",
          url.host?.lowercased() == SsoScripts.siteHost else {
        return false
    }
    let path = url.path
    return path == "/NPGo" || path.hasPrefix("/NPGo/")
}

private func isNpgoLoginUrl(_ urlString: String?) -> Bool {
    guard isNpgoSite(urlString), let urlString, let url = URL(string: urlString) else {
        return false
    }
    let lower = url.path.lowercased()
    return lower.hasPrefix("/npgo/") && lower.contains("login")
}

private func fetchNpgoCookiesAsync(_ completion: @escaping (String) -> Void) {
    WKWebsiteDataStore.default().httpCookieStore.getAllCookies { cookies in
        completion(formatNpgoCookieHeader(from: cookies))
    }
}

private func clearNpgoAuthCookiesAsync(_ completion: @escaping () -> Void) {
    let store = WKWebsiteDataStore.default().httpCookieStore
    let authNames = Set(["nr1users", "nr2users", "asp.net_sessionid", "users.sid"])
    store.getAllCookies { cookies in
        let targets = cookies.filter { c in
            let d = c.domain.trimmingCharacters(in: CharacterSet(charactersIn: ".")).lowercased()
            let hostMatch = d == SsoScripts.siteHost || SsoScripts.siteHost.hasSuffix("." + d)
            return hostMatch && authNames.contains(c.name.lowercased())
        }
        guard !targets.isEmpty else {
            completion()
            return
        }
        let group = DispatchGroup()
        for c in targets {
            group.enter()
            store.delete(c) { group.leave() }
        }
        group.notify(queue: .main) { completion() }
    }
}

// MARK: - Visible SsoViewController

final class SsoViewController: UIViewController, WKNavigationDelegate, WKUIDelegate {
    private let initialUrl: String
    private let autoLogin: Bool
    private let silent: Bool
    private let clearNpgo: Bool

    private var webView: WKWebView!
    private var errorLabel: UILabel!
    private var delivered = false
    private var completed = false
    private var destroyed = false
    private var probeGeneration = 0
    private var probeAttempt = 0
    private var autoClicks = 0

    init(initialUrl: String, autoLogin: Bool, silent: Bool, clearNpgo: Bool) {
        self.initialUrl = isWebUrl(initialUrl) ? initialUrl : SsoScripts.siteUrl
        self.autoLogin = autoLogin
        self.silent = silent
        self.clearNpgo = clearNpgo
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .fullScreen
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = silent ? .clear : .systemBackground

        let config = WKWebViewConfiguration()
        config.websiteDataStore = .default()
        config.defaultWebpagePreferences.allowsContentJavaScript = true

        webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.translatesAutoresizingMaskIntoConstraints = false
        if silent {
            webView.alpha = 0.01
            webView.isUserInteractionEnabled = false
        }

        errorLabel = UILabel()
        errorLabel.textColor = .systemRed
        errorLabel.numberOfLines = 0
        errorLabel.font = .systemFont(ofSize: 14)
        errorLabel.isHidden = true
        errorLabel.translatesAutoresizingMaskIntoConstraints = false

        if !silent {
            let header = UIView()
            header.backgroundColor = .secondarySystemBackground
            header.translatesAutoresizingMaskIntoConstraints = false

            let titleLabel = UILabel()
            titleLabel.text = "Microsoft sign-in"
            titleLabel.font = .systemFont(ofSize: 16, weight: .semibold)
            titleLabel.translatesAutoresizingMaskIntoConstraints = false

            let finishBtn = UIButton(type: .system)
            finishBtn.setTitle("Finish sign-in", for: .normal)
            finishBtn.titleLabel?.font = .systemFont(ofSize: 14, weight: .medium)
            finishBtn.addTarget(self, action: #selector(onFinishTapped), for: .touchUpInside)
            finishBtn.translatesAutoresizingMaskIntoConstraints = false

            let closeBtn = UIButton(type: .system)
            closeBtn.setTitle("✕", for: .normal)
            closeBtn.titleLabel?.font = .systemFont(ofSize: 18, weight: .medium)
            closeBtn.addTarget(self, action: #selector(onCloseTapped), for: .touchUpInside)
            closeBtn.translatesAutoresizingMaskIntoConstraints = false

            header.addSubview(titleLabel)
            header.addSubview(finishBtn)
            header.addSubview(closeBtn)
            view.addSubview(header)
            view.addSubview(webView)
            view.addSubview(errorLabel)

            let safe = view.safeAreaLayoutGuide
            NSLayoutConstraint.activate([
                header.topAnchor.constraint(equalTo: safe.topAnchor),
                header.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                header.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                header.heightAnchor.constraint(equalToConstant: 48),

                titleLabel.leadingAnchor.constraint(equalTo: header.leadingAnchor, constant: 14),
                titleLabel.centerYAnchor.constraint(equalTo: header.centerYAnchor),

                closeBtn.trailingAnchor.constraint(equalTo: header.trailingAnchor, constant: -10),
                closeBtn.centerYAnchor.constraint(equalTo: header.centerYAnchor),
                closeBtn.widthAnchor.constraint(equalToConstant: 36),

                finishBtn.trailingAnchor.constraint(equalTo: closeBtn.leadingAnchor, constant: -8),
                finishBtn.centerYAnchor.constraint(equalTo: header.centerYAnchor),

                webView.topAnchor.constraint(equalTo: header.bottomAnchor),
                webView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                webView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                webView.bottomAnchor.constraint(equalTo: errorLabel.topAnchor),

                errorLabel.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 14),
                errorLabel.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -14),
                errorLabel.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -8),
            ])
        } else {
            view.addSubview(webView)
            NSLayoutConstraint.activate([
                webView.topAnchor.constraint(equalTo: view.topAnchor),
                webView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
                webView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                webView.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            ])
            DispatchQueue.main.asyncAfter(deadline: .now() + SsoScripts.silentTimeout) { [weak self] in
                guard let self, !self.delivered, !self.destroyed else { return }
                self.closeCancelled()
            }
        }

        let startLoad = { [weak self] in
            guard let self, !self.destroyed, let url = URL(string: self.initialUrl) else { return }
            self.webView.load(URLRequest(url: url))
        }

        if clearNpgo {
            clearNpgoAuthCookiesAsync(startLoad)
        } else {
            startLoad()
        }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        if isBeingDismissed {
            destroyed = true
            reportCancelledIfNeeded()
        }
    }

    @objc private func onFinishTapped() {
        guard !destroyed, !delivered else { return }
        delivered = true
        let currentUrl = webView.url?.absoluteString ?? ""
        fetchNpgoCookiesAsync { [weak self] cookies in
            guard let self, !self.destroyed else { return }
            self.webView.evaluateJavaScript(SsoScripts.nameScript) { result, _ in
                guard !self.destroyed else { return }
                let probe = parseAuthProbe(result)
                self.handoff(cookies: cookies, url: currentUrl, name: probe.name)
            }
        }
    }

    @objc private func onCloseTapped() {
        closeCancelled()
    }

    private func closeCancelled() {
        guard !destroyed else { return }
        reportCancelledIfNeeded()
        dismiss(animated: !silent)
    }

    private func reportCancelledIfNeeded() {
        guard !completed else { return }
        completed = true
        npgo_ios_on_sso_cancelled()
    }

    private func handoff(cookies: String, url: String, name: String?) {
        guard !destroyed, !completed else { return }
        completed = true
        cookies.withCString { cCookies in
            url.withCString { cUrl in
                (name ?? "").withCString { cName in
                    npgo_ios_on_web_session(cCookies, cUrl, cName)
                }
            }
        }
        dismiss(animated: !silent)
    }

    private func deliverCallback(url: String) {
        guard !destroyed, !delivered else { return }
        delivered = true
        fetchNpgoCookiesAsync { [weak self] cookies in
            guard let self, !self.destroyed, !self.completed else { return }
            self.completed = true
            url.withCString { cUrl in
                cookies.withCString { cCookies in
                    npgo_ios_on_sso_callback(cUrl, cCookies)
                }
            }
            self.dismiss(animated: !self.silent)
        }
    }

    // MARK: WKNavigationDelegate

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        let urlStr = navigationAction.request.url?.absoluteString
        if isCallbackUrl(urlStr), let urlStr {
            decisionHandler(.cancel)
            deliverCallback(url: urlStr)
            return
        }
        if navigationAction.targetFrame?.isMainFrame == false {
            if let urlStr,
               isWebUrl(urlStr) || urlStr.hasPrefix("about:") || urlStr.hasPrefix("blob:") || urlStr.hasPrefix("data:") {
                decisionHandler(.allow)
                return
            }
        }
        if isWebUrl(urlStr) || (urlStr?.hasPrefix("about:") == true) {
            decisionHandler(.allow)
            return
        }
        decisionHandler(.cancel)
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if navigationAction.targetFrame == nil {
            webView.load(navigationAction.request)
        }
        return nil
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        probeGeneration += 1
        if let urlStr = webView.url?.absoluteString, isCallbackUrl(urlStr) {
            webView.stopLoading()
            deliverCallback(url: urlStr)
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard let urlStr = webView.url?.absoluteString else { return }
        tryAdoptWebSession(url: urlStr)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        handleLoadError(error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        handleLoadError(error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        if !destroyed && !delivered {
            webView.reload()
        }
    }

    private func handleLoadError(_ error: Error) {
        let nsErr = error as NSError
        if nsErr.code == NSURLErrorCancelled { return }
        if silent {
            closeCancelled()
            return
        }
        errorLabel.text = "Could not load sign-in page: \(error.localizedDescription)"
        errorLabel.isHidden = false
    }

    private func tryAdoptWebSession(url: String) {
        guard !destroyed, !delivered, isNpgoSite(url) else { return }
        fetchNpgoCookiesAsync { [weak self] cookies in
            guard let self, !self.destroyed, !self.delivered else { return }
            let hasSession = cookies.contains("nr2Users")
            if isNpgoLoginUrl(url) {
                if self.autoLogin && hasSession {
                    self.autoClickLogin()
                }
                return
            }
            guard hasSession else {
                if self.autoLogin {
                    self.autoClickLogin()
                }
                return
            }
            self.probeGeneration += 1
            self.probeAttempt = 0
            self.probeAuthentication(generation: self.probeGeneration)
        }
    }

    private func probeAuthentication(generation: Int) {
        guard !destroyed, !delivered, generation == probeGeneration else { return }
        probeAttempt += 1
        let attempt = probeAttempt
        webView.evaluateJavaScript(SsoScripts.nameScript) { [weak self] value, _ in
            guard let self, !self.destroyed, !self.delivered, generation == self.probeGeneration else { return }
            let probe = parseAuthProbe(value)
            let currentUrl = self.webView.url?.absoluteString ?? ""
            let urlIsLogin = isNpgoLoginUrl(currentUrl)
            fetchNpgoCookiesAsync { [weak self] cookies in
                guard let self, !self.destroyed, !self.delivered, generation == self.probeGeneration else { return }
                let hasCookie = cookies.contains("nr2Users")
                if urlIsLogin || probe.loginPrompt {
                    if self.autoLogin {
                        self.autoClickLogin()
                    }
                    return
                }
                if hasCookie && probe.name != nil {
                    self.delivered = true
                    self.handoff(cookies: cookies, url: currentUrl, name: probe.name)
                    return
                }
                if hasCookie && attempt >= SsoScripts.authProbeSettleAttempts {
                    self.delivered = true
                    self.handoff(cookies: cookies, url: currentUrl, name: nil)
                    return
                }
                if attempt >= SsoScripts.authProbeAttempts {
                    if self.silent {
                        self.closeCancelled()
                    }
                    return
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + SsoScripts.authProbeDelay) { [weak self] in
                    self?.probeAuthentication(generation: generation)
                }
            }
        }
    }

    private func autoClickLogin() {
        guard autoLogin, !destroyed, !delivered else { return }
        guard autoClicks < 15 else {
            if silent { closeCancelled() }
            return
        }
        autoClicks += 1
        webView.evaluateJavaScript(SsoScripts.autoClickScript) { [weak self] result, _ in
            guard let self, !self.destroyed, !self.delivered else { return }
            if (result as? String) != "clicked" {
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.7) { [weak self] in
                    self?.autoClickLogin()
                }
            }
        }
    }
}

// MARK: - Headless BackgroundSsoRefresh

private final class BackgroundSsoRefresh: NSObject, WKNavigationDelegate, WKUIDelegate {
    private static var active: BackgroundSsoRefresh?

    private let initialUrl: String
    private var webView: WKWebView?
    private var done = false
    private var probeGeneration = 0
    private var pageGeneration = 0
    private var autoClicks = 0
    private var autoClickLoop = false
    private var leftSite = false
    private var timeoutWork: DispatchWorkItem?

    private init(url: String) {
        self.initialUrl = isWebUrl(url) ? url : SsoScripts.siteUrl
    }

    static func start(url: String) {
        DispatchQueue.main.async {
            active?.dispose()
            let instance = BackgroundSsoRefresh(url: url)
            active = instance
            instance.begin()
        }
    }

    static func cancel() {
        DispatchQueue.main.async {
            active?.dispose()
        }
    }

    private func attachToWindowIfNeeded(_ view: WKWebView, attempts: Int = 6) {
        guard !done, view.superview == nil else { return }
        if let window = activeKeyWindow() {
            window.addSubview(view)
            return
        }
        if attempts > 1 {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self, weak view] in
                guard let self, let view, self.webView === view else { return }
                self.attachToWindowIfNeeded(view, attempts: attempts - 1)
            }
        }
    }

    private func begin() {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .default()
        config.defaultWebpagePreferences.allowsContentJavaScript = true

        let view = WKWebView(frame: CGRect(x: -2000, y: 0, width: 1080, height: 1920), configuration: config)
        view.navigationDelegate = self
        view.uiDelegate = self
        view.alpha = 0.01
        view.isUserInteractionEnabled = false
        attachToWindowIfNeeded(view)
        webView = view

        let timeout = DispatchWorkItem { [weak self] in
            guard let self, !self.done else { return }
            os_log("background refresh timed out", log: ssoLog, type: .info)
            self.fallBack()
        }
        timeoutWork = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + SsoScripts.silentTimeout, execute: timeout)

        clearNpgoAuthCookiesAsync { [weak self] in
            guard let self, !self.done, let url = URL(string: self.initialUrl) else { return }
            self.webView?.load(URLRequest(url: url))
        }
    }

    private func dispose() {
        done = true
        timeoutWork?.cancel()
        timeoutWork = nil
        if BackgroundSsoRefresh.active === self {
            BackgroundSsoRefresh.active = nil
        }
        if let view = webView {
            webView = nil
            view.stopLoading()
            view.navigationDelegate = nil
            view.uiDelegate = nil
            view.removeFromSuperview()
        }
    }

    private func handoff(name: String?) {
        guard !done else { return }
        done = true
        let pageUrl = webView?.url?.absoluteString ?? ""
        fetchNpgoCookiesAsync { [weak self] cookies in
            guard let self else { return }
            cookies.withCString { cCookies in
                pageUrl.withCString { cUrl in
                    (name ?? "").withCString { cName in
                        npgo_ios_on_web_session(cCookies, cUrl, cName)
                    }
                }
            }
            self.dispose()
        }
    }

    private func fail(_ reason: String) {
        guard !done else { return }
        done = true
        os_log("background refresh failed: %{public}@", log: ssoLog, type: .info, reason)
        npgo_ios_on_sso_cancelled()
        dispose()
    }

    private func fallBack() {
        guard !done else { return }
        done = true
        let targetUrl = initialUrl
        dispose()
        withTopViewController(
            present: { presenter in
                let vc = SsoViewController(initialUrl: targetUrl, autoLogin: true, silent: true, clearNpgo: true)
                presenter.present(vc, animated: false)
            },
            onUnavailable: {
                npgo_ios_on_sso_cancelled()
            }
        )
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        let target = navigationAction.request.url?.absoluteString
        if navigationAction.targetFrame?.isMainFrame == false {
            if let target,
               isWebUrl(target) || target.hasPrefix("about:") || target.hasPrefix("blob:") || target.hasPrefix("data:") {
                decisionHandler(.allow)
                return
            }
        }
        if isWebUrl(target) || (target?.hasPrefix("about:") == true) {
            decisionHandler(.allow)
        } else {
            decisionHandler(.cancel)
        }
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if navigationAction.targetFrame == nil {
            webView.load(navigationAction.request)
        }
        return nil
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        probeGeneration += 1
        pageGeneration += 1
        autoClickLoop = false
        if let pageUrl = webView.url?.absoluteString, isWebUrl(pageUrl), !isNpgoSite(pageUrl) {
            leftSite = true
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard !done, let pageUrl = webView.url?.absoluteString else { return }
        if !isNpgoSite(pageUrl) {
            leftSite = true
            let gen = pageGeneration
            DispatchQueue.main.asyncAfter(deadline: .now() + 4.0) { [weak self] in
                self?.checkNeedsUser(generation: gen)
            }
            return
        }
        tryAdopt(pageUrl: pageUrl)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        let nsErr = error as NSError
        if nsErr.code == NSURLErrorCancelled { return }
        fail("load error \(nsErr.code)")
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        let nsErr = error as NSError
        if nsErr.code == NSURLErrorCancelled { return }
        fail("navigation error \(nsErr.code)")
    }

    private func checkNeedsUser(generation: Int) {
        guard !done, generation == pageGeneration, let webView else { return }
        webView.evaluateJavaScript(SsoScripts.needsUserScript) { [weak self] value, _ in
            guard let self, !self.done, generation == self.pageGeneration else { return }
            if (value as? Bool) == true {
                self.fail("Microsoft sign-in needs user input")
            }
        }
    }

    private func tryAdopt(pageUrl: String) {
        guard !done else { return }
        fetchNpgoCookiesAsync { [weak self] cookies in
            guard let self, !self.done else { return }
            if isNpgoLoginUrl(pageUrl) || !cookies.contains("nr2Users") {
                self.autoClickLogin()
                return
            }
            self.probeGeneration += 1
            self.probeAuthentication(generation: self.probeGeneration, attempt: 1)
        }
    }

    private func probeAuthentication(generation: Int, attempt: Int) {
        guard !done, generation == probeGeneration, let webView else { return }
        webView.evaluateJavaScript(SsoScripts.nameScript) { [weak self] value, _ in
            guard let self, !self.done, generation == self.probeGeneration else { return }
            let probe = parseAuthProbe(value)
            let urlIsLogin = isNpgoLoginUrl(self.webView?.url?.absoluteString)
            fetchNpgoCookiesAsync { [weak self] cookies in
                guard let self, !self.done, generation == self.probeGeneration else { return }
                let fresh = cookies.contains("nr2Users")
                let proven = fresh && (self.leftSite || probe.name != nil)
                if urlIsLogin || probe.loginPrompt {
                    self.autoClickLogin()
                    return
                }
                if proven {
                    self.handoff(name: probe.name)
                    return
                }
                if attempt >= 30 {
                    self.fallBack()
                    return
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { [weak self] in
                    self?.probeAuthentication(generation: generation, attempt: attempt + 1)
                }
            }
        }
    }

    private func autoClickLogin() {
        guard !done, !autoClickLoop else { return }
        autoClickLoop = true
        clickLogin()
    }

    private func clickLogin() {
        guard !done, let webView else {
            autoClickLoop = false
            return
        }
        let gen = pageGeneration
        if autoClicks >= 30 {
            fallBack()
            return
        }
        autoClicks += 1
        webView.evaluateJavaScript(SsoScripts.autoClickScript) { [weak self] result, _ in
            guard let self, !self.done else { return }
            if (result as? String) == "clicked" {
                self.autoClickLoop = false
            } else if gen == self.pageGeneration {
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { [weak self] in
                    self?.clickLogin()
                }
            } else {
                self.autoClickLoop = false
            }
        }
    }
}

// MARK: - FFI Entry Points

@_cdecl("npgo_ios_open_sso")
public func npgo_ios_open_sso(
    _ urlPtr: UnsafePointer<CChar>?,
    _ autoLogin: Bool,
    _ silent: Bool,
    _ clearNpgo: Bool
) -> Bool {
    let url = urlPtr.map { String(cString: $0) } ?? SsoScripts.siteUrl
    withTopViewController(
        present: { presenter in
            let vc = SsoViewController(
                initialUrl: url,
                autoLogin: autoLogin,
                silent: silent,
                clearNpgo: clearNpgo
            )
            presenter.present(vc, animated: !silent)
        },
        onUnavailable: {
            os_log("failed to present SSO controller: no topViewController", log: ssoLog, type: .error)
            npgo_ios_on_sso_cancelled()
        }
    )
    return true
}

@_cdecl("npgo_ios_start_background_refresh")
public func npgo_ios_start_background_refresh(_ urlPtr: UnsafePointer<CChar>?) {
    let url = urlPtr.map { String(cString: $0) } ?? SsoScripts.siteUrl
    BackgroundSsoRefresh.start(url: url)
}

@_cdecl("npgo_ios_cancel_background_refresh")
public func npgo_ios_cancel_background_refresh() {
    BackgroundSsoRefresh.cancel()
}
