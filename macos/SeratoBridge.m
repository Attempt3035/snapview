// Apple Clang 12 paired with the macOS 12 SDK rejects format_arg on
// NSBundle's NSAttributedString return type. Foundation allows overriding
// this optional format-checking annotation before importing its headers.
#if defined(__apple_build_version__) && __apple_build_version__ < 13000000
#define NS_FORMAT_ARGUMENT(A)
#endif
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <unistd.h>

static NSString *const seratoID = @"com.serato.seratodj";

static void finish(NSString *message) __attribute__((noreturn));
static void finish(NSString *message) {
    puts(message.UTF8String);
    exit(0);
}

static void checkAccess(BOOL prompt) {
    NSMutableDictionary *options = [@{
        (__bridge NSString *)kAXTrustedCheckOptionPrompt: @(prompt)
    } mutableCopy];
    if (@available(macOS 27.3, *)) {
        // Resolve at runtime so builds made with a Big Sur SDK can still
        // request Serato-only access when launched on a newer system.
        CFStringRef const *key = dlsym(RTLD_DEFAULT, "kAXTrustedCheckOptionTargetBundleIdentifier");
        if (!key || !*key) finish(@"Serato-only Accessibility permission is unavailable");
        options[(__bridge NSString *)*key] = seratoID;
    }
    if (!AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options)) {
        if (@available(macOS 27.3, *)) {
            finish(@"Allow Snapview Serato Bridge to access Serato DJ Pro under System & App Protection Override → Choose Apps");
        }
        finish(@"Enable Snapview Serato Bridge in Privacy → Accessibility, then retry");
    }
}

static void key(NSRunningApplication *target, CGKeyCode code, CGEventFlags flags, NSString *text) {
    if (target.terminated || !target.active) finish(@"Serato lost focus");
    CGEventSourceRef source = CGEventSourceCreate(kCGEventSourceStateCombinedSessionState);
    CGEventRef down = CGEventCreateKeyboardEvent(source, code, true);
    CGEventRef up = CGEventCreateKeyboardEvent(source, code, false);
    if (!down || !up) finish(@"Could not create keyboard events");
    CGEventSetFlags(down, flags);
    CGEventSetFlags(up, flags);
    if (text) {
        UniChar units[255];
        if (text.length > 255) finish(@"Search text too long");
        [text getCharacters:units range:NSMakeRange(0, text.length)];
        CGEventKeyboardSetUnicodeString(down, text.length, units);
    }
    // Even where Accessibility grants general control, address only Serato.
    pid_t pid = target.processIdentifier;
    CGEventPostToPid(pid, down);
    usleep(35000);
    CGEventPostToPid(pid, up);
    CFRelease(down);
    CFRelease(up);
    if (source) CFRelease(source);
}

int main(void) {
    @autoreleasepool {
        NSArray<NSString *> *args = NSProcessInfo.processInfo.arguments;
        if (args.count < 2) finish(@"Invalid Serato request");
        NSString *action = args[1];
        NSRunningApplication *target =
            [NSRunningApplication runningApplicationsWithBundleIdentifier:seratoID].firstObject;
        if (!target) finish(@"Serato DJ Pro is closed");
        NSString *pid = [NSString stringWithFormat:@"%d", target.processIdentifier];
        BOOL authorize = [action isEqualToString:@"authorize"];
        checkAccess(authorize);
        if ([action isEqualToString:@"search"] && args.count == 4 && [args[2] isEqualToString:pid]) {
            NSString *query = args[3];
            if (!query.length || query.length > 255 ||
                [query rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location != NSNotFound)
                finish(@"Unsupported search text");
            key(target, 3, kCGEventFlagMaskControl, nil); // Control-F
            usleep(65000);
            key(target, 0, kCGEventFlagMaskCommand, nil); // Command-A
            usleep(20000);
            key(target, 0xff, 0, query);
        } else if ([action isEqualToString:@"confirm"] && args.count == 3 && [args[2] isEqualToString:pid]) {
            key(target, 36, 0, nil); // Return
        } else if (!authorize && ![action isEqualToString:@"check"]) {
            finish(@"Serato restarted or invalid request");
        }
        finish([@"ok " stringByAppendingString:pid]);
    }
}
