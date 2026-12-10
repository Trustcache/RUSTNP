#import <UIKit/UIKit.h>
#import <objc/runtime.h>
#import "npgo_bridge.h"

static BOOL gStatusBarDarkUi = NO;
static BOOL gStatusBarStyled = NO;
static __weak UIWindow *gTrackedWindow = nil;

static UIStatusBarStyle npgo_preferredStatusBarStyle(id self, SEL _cmd) {
    (void)self;
    (void)_cmd;
    if (!gStatusBarStyled) {
        return UIStatusBarStyleDefault;
    }
    if (@available(iOS 13.0, *)) {
        return gStatusBarDarkUi ? UIStatusBarStyleLightContent : UIStatusBarStyleDarkContent;
    }
    return gStatusBarDarkUi ? UIStatusBarStyleLightContent : UIStatusBarStyleDefault;
}

static BOOL npgo_applicationOpenURL(id self, SEL _cmd, UIApplication *app, NSURL *url, NSDictionary<UIApplicationOpenURLOptionsKey, id> *options) {
    (void)self;
    (void)_cmd;
    (void)app;
    (void)options;
    if (url != nil && url.absoluteString != nil) {
        npgo_ios_on_open_url(url.absoluteString.UTF8String);
        return YES;
    }
    return NO;
}

static UIWindow * _Nullable npgo_pick_best_window(NSArray<UIWindow *> *windows) {
    for (UIWindow *w in windows) {
        if (w.isKeyWindow && !w.isHidden && w.rootViewController != nil) {
            return w;
        }
    }
    for (UIWindow *w in windows) {
        if (w.isKeyWindow && w.rootViewController != nil) {
            return w;
        }
    }
    for (UIWindow *w in windows) {
        if (!w.isHidden && w.rootViewController != nil) {
            return w;
        }
    }
    for (UIWindow *w in windows) {
        if (w.rootViewController != nil) {
            return w;
        }
    }
    for (UIWindow *w in windows) {
        if (w.isKeyWindow && !w.isHidden) {
            return w;
        }
    }
    for (UIWindow *w in windows) {
        if (!w.isHidden) {
            return w;
        }
    }
    return windows.firstObject;
}

static NSArray<UIWindow *> *npgo_legacy_windows(UIApplication *app) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    return app.windows ?: @[];
#pragma clang diagnostic pop
}

@implementation NpgoLifecycleHook

+ (void)load {
    NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
    [center addObserver:self
               selector:@selector(onDidFinishLaunching:)
                   name:UIApplicationDidFinishLaunchingNotification
                 object:nil];
    [center addObserver:self
               selector:@selector(onDidBecomeActive:)
                   name:UIApplicationDidBecomeActiveNotification
                 object:nil];
    [center addObserver:self
               selector:@selector(onWindowTracked:)
                   name:UIWindowDidBecomeKeyNotification
                 object:nil];
    [center addObserver:self
               selector:@selector(onWindowTracked:)
                   name:UIWindowDidBecomeVisibleNotification
                 object:nil];
}

+ (void)onWindowTracked:(NSNotification *)note {
    UIWindow *window = [note.object isKindOfClass:[UIWindow class]] ? (UIWindow *)note.object : nil;
    if (window == nil) {
        return;
    }
    UIWindow *current = gTrackedWindow;
    if (window.rootViewController != nil || current == nil || current.rootViewController == nil) {
        gTrackedWindow = window;
    }
}

+ (nullable UIWindow *)activeWindow {
    UIApplication *app = [UIApplication sharedApplication];
    if (@available(iOS 13.0, *)) {
        UIWindow *fallbackSceneWindow = nil;
        for (UIScene *scene in app.connectedScenes) {
            if (![scene isKindOfClass:[UIWindowScene class]]) {
                continue;
            }
            UIWindowScene *ws = (UIWindowScene *)scene;
            UIWindow *picked = npgo_pick_best_window(ws.windows);
            if (picked != nil) {
                if (ws.activationState == UISceneActivationStateForegroundActive && picked.rootViewController != nil) {
                    return picked;
                }
                if (fallbackSceneWindow == nil || (fallbackSceneWindow.rootViewController == nil && picked.rootViewController != nil)) {
                    fallbackSceneWindow = picked;
                }
            }
        }
        if (fallbackSceneWindow != nil && fallbackSceneWindow.rootViewController != nil) {
            return fallbackSceneWindow;
        }
        UIWindow *legacy = npgo_pick_best_window(npgo_legacy_windows(app));
        if (legacy != nil) {
            return legacy;
        }
        if (fallbackSceneWindow != nil) {
            return fallbackSceneWindow;
        }
    } else {
        UIWindow *legacy = npgo_pick_best_window(npgo_legacy_windows(app));
        if (legacy != nil) {
            return legacy;
        }
    }

    UIWindow *tracked = gTrackedWindow;
    if (tracked != nil) {
        return tracked;
    }

    id<UIApplicationDelegate> delegate = app.delegate;
    if (delegate != nil && [delegate respondsToSelector:@selector(window)]) {
        return [delegate window];
    }
    return nil;
}

+ (nullable UIViewController *)topViewController {
    UIViewController *vc = [self activeWindow].rootViewController;
    if (vc == nil) {
        UIApplication *app = [UIApplication sharedApplication];
        if (@available(iOS 13.0, *)) {
            for (UIScene *scene in app.connectedScenes) {
                if (![scene isKindOfClass:[UIWindowScene class]]) {
                    continue;
                }
                UIWindow *picked = npgo_pick_best_window(((UIWindowScene *)scene).windows);
                if (picked.rootViewController != nil) {
                    vc = picked.rootViewController;
                    break;
                }
            }
        }
        if (vc == nil) {
            vc = npgo_pick_best_window(npgo_legacy_windows(app)).rootViewController;
        }
        if (vc == nil) {
            vc = gTrackedWindow.rootViewController;
        }
    }

    for (int depth = 0; depth < 24 && vc != nil; depth++) {
        UIViewController *presented = vc.presentedViewController;
        if (presented != nil && !presented.isBeingDismissed) {
            vc = presented;
            continue;
        }
        if ([vc isKindOfClass:[UINavigationController class]]) {
            UINavigationController *nav = (UINavigationController *)vc;
            UIViewController *next = nav.visibleViewController ?: nav.topViewController;
            if (next != nil && next != vc) {
                vc = next;
                continue;
            }
        }
        if ([vc isKindOfClass:[UITabBarController class]]) {
            UIViewController *next = ((UITabBarController *)vc).selectedViewController;
            if (next != nil && next != vc) {
                vc = next;
                continue;
            }
        }
        if ([vc isKindOfClass:[UISplitViewController class]]) {
            UIViewController *next = ((UISplitViewController *)vc).viewControllers.lastObject;
            if (next != nil && next != vc) {
                vc = next;
                continue;
            }
        }
        break;
    }
    return vc;
}

+ (void)onDidFinishLaunching:(NSNotification *)note {
    id<UIApplicationDelegate> delegate = [UIApplication sharedApplication].delegate;
    if (delegate != nil) {
        Class cls = object_getClass(delegate);
        SEL sel = @selector(application:openURL:options:);
        if (!class_addMethod(cls, sel, (IMP)npgo_applicationOpenURL, "B@:@@@")) {
            Method m = class_getInstanceMethod(cls, sel);
            if (m != NULL) {
                method_setImplementation(m, (IMP)npgo_applicationOpenURL);
            }
        }
    }

    NSURL *launchUrl = note.userInfo[UIApplicationLaunchOptionsURLKey];
    if ([launchUrl isKindOfClass:[NSURL class]] && launchUrl.absoluteString != nil) {
        npgo_ios_on_open_url(launchUrl.absoluteString.UTF8String);
    }
}

+ (void)onDidBecomeActive:(NSNotification *)note {
    (void)note;
    npgo_ios_on_resumed();
}

+ (void)installStatusBarDark:(BOOL)dark {
    gStatusBarDarkUi = dark;
    gStatusBarStyled = YES;
    dispatch_async(dispatch_get_main_queue(), ^{
        UIWindow *keyWindow = [self activeWindow];
        UIViewController *vc = keyWindow.rootViewController;
        if (vc != nil) {
            Class vcClass = object_getClass(vc);
            SEL sel = @selector(preferredStatusBarStyle);
            if (!class_addMethod(vcClass, sel, (IMP)npgo_preferredStatusBarStyle, "q@:")) {
                Method m = class_getInstanceMethod(vcClass, sel);
                if (m != NULL) {
                    method_setImplementation(m, (IMP)npgo_preferredStatusBarStyle);
                }
            }
            [vc setNeedsStatusBarAppearanceUpdate];
        }
    });
}

@end

void npgo_objc_set_status_bar_dark(bool dark) {
    [NpgoLifecycleHook installStatusBarDark:dark ? YES : NO];
}

int main(int argc, char *argv[]) {
    (void)argc;
    (void)argv;
    @autoreleasepool {
        return npgo_ios_main();
    }
}
