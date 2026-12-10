#ifndef NPGO_BRIDGE_H
#define NPGO_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

int32_t npgo_ios_main(void);

void npgo_ios_on_resumed(void);
void npgo_ios_on_insets_or_theme_changed(void);
void npgo_ios_on_open_url(const char *uri);
void npgo_ios_on_sso_callback(const char *uri, const char *cookies);
void npgo_ios_on_web_session(const char *cookies, const char *url, const char *name);
void npgo_ios_on_sso_cancelled(void);
void npgo_ios_on_splash_gif_changed(void);
void npgo_ios_on_mc_picked(int64_t ticket, int32_t status, const char *name, const uint8_t *bytes, size_t len);
void npgo_ios_on_mc_saved(int64_t ticket, int32_t status);
void npgo_ios_on_scan_closed(const char *error_message);

char *npgo_ios_scan_frame(
    const uint8_t *luma_ptr,
    size_t luma_len,
    int32_t width,
    int32_t height,
    int32_t row_stride,
    int32_t roi_left,
    int32_t roi_top,
    int32_t roi_width,
    int32_t roi_height,
    bool thorough,
    bool magnified,
    bool enhanced,
    float *out_location,
    size_t out_location_len
);

void npgo_ios_free_rust_string(char *ptr);

#ifdef __cplusplus
}
#endif

#ifdef __OBJC__
#import <UIKit/UIKit.h>

NS_ASSUME_NONNULL_BEGIN
@interface NpgoLifecycleHook : NSObject
+ (nullable UIWindow *)activeWindow;
+ (nullable UIViewController *)topViewController;
+ (void)installStatusBarDark:(BOOL)dark;
@end
NS_ASSUME_NONNULL_END
#endif

#endif
