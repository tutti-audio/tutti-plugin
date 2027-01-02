// What does a second request for a view give, after a first that is never answered? Apple's delay,
// out of process, with nothing of ours.
//
// --mode look:  open until a first request is unanswered for 2 s; then ask again, let go and ask a
//               third time, and ask a new unit. Each view that is looked at is described and tried.
// --mode early: ask a second time 0, 5, 20 and 100 ms after the first, which may still be on its
//               way.
//
// A view is tried like this: it is in a window on the screen, the window is captured, every
// parameter of the unit is changed, and the window is captured again. A view that is alive draws
// more than one colour and draws something else after the change.
//
// Lines: LOOK (one view), HANG, EARLY (one open of that mode), SUMMARY.

#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <Cocoa/Cocoa.h>
#import <CoreAudioKit/CoreAudioKit.h>
#import <QuartzCore/QuartzCore.h>
#import <objc/runtime.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static const char *name = "look";
static const char *mode = "look";
static int opens = 300;
static int hangsWanted = 15;
static int maxSeconds = 300;
static bool ours = false; // no activation policy, no launch, a window never ordered in
static const char *directory = ".";

static double now(void) { return [NSProcessInfo processInfo].systemUptime; }

// Turns the loop as -[NSApplication run] does, or as the trials do.
static void pump(double milliseconds) {
    double until = now() + milliseconds / 1000.0;
    do {
        @autoreleasepool {
            if (ours) {
                [[NSRunLoop currentRunLoop]
                       runMode:NSDefaultRunLoopMode
                    beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.002]];
            } else {
                NSEvent *event =
                    [NSApp nextEventMatchingMask:NSEventMaskAny
                                       untilDate:[NSDate dateWithTimeIntervalSinceNow:0.002]
                                          inMode:NSDefaultRunLoopMode
                                         dequeue:YES];
                if (event != nil) {
                    [NSApp sendEvent:event];
                }
            }
        }
    } while (now() < until);
}

// ---------------------------------------------------------------------------------------------

@interface Ask : NSObject
@property(nonatomic) double at;
@property(nonatomic) double answeredAt; // under @synchronized, as the controller
@property(nonatomic, strong) NSViewController *controller;
@end

@implementation Ask
@end

static Ask *ask(AUAudioUnit *unit) {
    Ask *one = [Ask new];
    one.at = now();
    [unit requestViewControllerWithCompletionHandler:^(AUViewControllerBase *controller) {
        @synchronized(one) {
            one.answeredAt = now();
            one.controller = controller;
        }
    }];
    return one;
}

static double answeredAt(Ask *one) {
    @synchronized(one) {
        return one.answeredAt;
    }
}

static NSViewController *controllerOf(Ask *one) {
    @synchronized(one) {
        return one.controller;
    }
}

// Waits until `limit` ms after the request was made; true when it is answered.
static bool waitFor(Ask *one, double limit) {
    while (answeredAt(one) == 0 && (now() - one.at) * 1000 < limit) {
        pump(1);
    }
    return answeredAt(one) != 0;
}

static NSString *afterMs(Ask *one) {
    double at = answeredAt(one);
    return at == 0 ? @"never" : [NSString stringWithFormat:@"%.0fms", (at - one.at) * 1000];
}

static AUAudioUnit *makeUnit(void) {
    AudioComponentDescription description = {0};
    description.componentType = kAudioUnitType_Effect;
    description.componentSubType = kAudioUnitSubType_Delay;
    description.componentManufacturer = kAudioUnitManufacturer_Apple;
    __block AUAudioUnit *made = nil;
    __block BOOL isDone = NO;
    [AUAudioUnit
        instantiateWithComponentDescription:description
                                    options:kAudioComponentInstantiation_LoadOutOfProcess
                          completionHandler:^(AUAudioUnit *unit, NSError *error) {
                            made = unit;
                            isDone = YES;
                          }];
    double until = now() + 5;
    while (!isDone && now() < until) {
        pump(1);
    }
    return made;
}

// ---------------------------------------------------------------------------------------------
// What a view is.

static NSString *tree(NSView *view, int depth) {
    NSMutableString *said = [NSMutableString
        stringWithFormat:@"%@(%.0fx%.0f)", NSStringFromClass([view class]),
                         view.frame.size.width, view.frame.size.height];
    if (depth < 5 && view.subviews.count > 0) {
        [said appendString:@"["];
        for (NSView *child in view.subviews) {
            [said appendFormat:@"%@ ", tree(child, depth + 1)];
        }
        [said appendString:@"]"];
    }
    return said;
}

static NSString *layers(CALayer *layer, int depth) {
    if (layer == nil) {
        return @"-";
    }
    NSMutableString *said = [NSMutableString stringWithString:NSStringFromClass([layer class])];
    if ([NSStringFromClass([layer class]) containsString:@"LayerHost"]) {
        @try {
            [said appendFormat:@"{contextId=%@}", [layer valueForKey:@"contextId"]];
        } @catch (NSException *exception) {
            [said appendString:@"{contextId=?}"];
        }
    }
    if (depth < 8 && layer.sublayers.count > 0) {
        [said appendString:@"["];
        for (CALayer *child in layer.sublayers) {
            [said appendFormat:@"%@ ", layers(child, depth + 1)];
        }
        [said appendString:@"]"];
    }
    return said;
}

// What a remote view says of itself: its questions that take no argument and change nothing.
static NSString *remoteSays(NSView *view) {
    NSMutableDictionary *said = [NSMutableDictionary dictionary];
    for (Class of = [view class]; of != Nil && of != [NSView class];
         of = class_getSuperclass(of)) {
        unsigned int count = 0;
        Method *methods = class_copyMethodList(of, &count);
        for (unsigned int i = 0; i < count; i++) {
            SEL selector = method_getName(methods[i]);
            NSString *method = NSStringFromSelector(selector);
            BOOL isAsked = [method hasPrefix:@"is"] || [method hasPrefix:@"has"] ||
                           [method hasPrefix:@"_is"] || [method hasPrefix:@"_has"] ||
                           [method isEqualToString:@"serviceProcessIdentifier"] ||
                           [method isEqualToString:@"serviceName"];
            if (!isAsked || method_getNumberOfArguments(methods[i]) != 2) {
                continue;
            }
            char type[8] = {0};
            method_getReturnType(methods[i], type, sizeof type - 1);
            if (strchr("BciIqQ@", type[0]) == NULL) {
                continue;
            }
            @try {
                NSMethodSignature *signature = [view methodSignatureForSelector:selector];
                NSInvocation *call = [NSInvocation invocationWithMethodSignature:signature];
                call.selector = selector;
                [call invokeWithTarget:view];
                if (type[0] == '@') {
                    __unsafe_unretained id value = nil;
                    [call getReturnValue:&value];
                    said[method] = [value description] ?: @"nil";
                } else {
                    long long value = 0;
                    [call getReturnValue:&value];
                    if (type[0] == 'B' || type[0] == 'c') {
                        value &= 0xff;
                    } else if (type[0] == 'i' || type[0] == 'I') {
                        value &= 0xffffffff;
                    }
                    said[method] = @(value);
                }
            } @catch (NSException *exception) {
                said[method] = @"raised";
            }
        }
        free(methods);
    }
    NSMutableString *line = [NSMutableString string];
    for (NSString *key in [said.allKeys sortedArrayUsingSelector:@selector(compare:)]) {
        [line appendFormat:@"%@=%@ ", key, said[key]];
    }
    return line;
}

static NSView *remoteView(NSView *view) {
    if ([NSStringFromClass([view class]) containsString:@"RemoteView"]) {
        return view;
    }
    for (NSView *child in view.subviews) {
        NSView *found = remoteView(child);
        if (found != nil) {
            return found;
        }
    }
    return nil;
}

// ---------------------------------------------------------------------------------------------
// What a view shows.

static NSBitmapImageRep *capture(NSWindow *window, const char *label) {
    char path[1024];
    char command[1200];
    snprintf(path, sizeof path, "%s/%s-%d-%s.png", directory, name, getpid(), label);
    unlink(path);
    snprintf(command, sizeof command, "screencapture -x -o -l %ld '%s' 2>/dev/null",
             (long)window.windowNumber, path);
    int status = system(command);
    NSData *data = [NSData dataWithContentsOfFile:[NSString stringWithUTF8String:path]];
    if (status != 0 || data == nil) {
        return nil;
    }
    return [NSBitmapImageRep imageRepWithData:data];
}

static unsigned long long pixel(NSBitmapImageRep *image, NSInteger x, NSInteger y) {
    NSUInteger sample[8] = {0};
    [image getPixel:sample atX:x y:y];
    return ((unsigned long long)sample[0] << 32) ^ ((unsigned long long)sample[1] << 16) ^
           sample[2];
}

static int colours(NSBitmapImageRep *image) {
    if (image == nil) {
        return -1;
    }
    NSMutableSet *seen = [NSMutableSet set];
    for (NSInteger y = 0; y < image.pixelsHigh; y += 3) {
        for (NSInteger x = 0; x < image.pixelsWide; x += 3) {
            if (seen.count < 1000) {
                [seen addObject:@(pixel(image, x, y))];
            }
        }
    }
    return (int)seen.count;
}

static long differing(NSBitmapImageRep *one, NSBitmapImageRep *other) {
    if (one == nil || other == nil || one.pixelsWide != other.pixelsWide ||
        one.pixelsHigh != other.pixelsHigh) {
        return -1;
    }
    long count = 0;
    for (NSInteger y = 0; y < one.pixelsHigh; y += 2) {
        for (NSInteger x = 0; x < one.pixelsWide; x += 2) {
            if (pixel(one, x, y) != pixel(other, x, y)) {
                count++;
            }
        }
    }
    return count;
}

static NSWindow *makeWindow(void) {
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(40, 40, 700, 500)
                                                   styleMask:NSWindowStyleMaskBorderless
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    window.releasedWhenClosed = NO;
    window.contentView.wantsLayer = YES;
    if (!ours) {
        [window orderFrontRegardless];
    }
    return window;
}

// Puts the view of `one` into the window, says what it is, tries it, and takes it out again.
static void look(NSWindow *window, AUAudioUnit *unit, Ask *one, const char *kind, int open) {
    @autoreleasepool {
        NSViewController *controller = controllerOf(one);
        if (controller == nil) {
            printf("LOOK name=%s open=%d kind=%s answered=%s controller=nil\n", name, open, kind,
                   afterMs(one).UTF8String);
            return;
        }
        NSView *view = controller.view;
        [window.contentView addSubview:view];
        [view setFrameOrigin:NSZeroPoint];
        NSString *atAnswer = tree(view, 0);
        pump(500);
        NSView *remote = remoteView(view);
        printf("LOOK name=%s open=%d kind=%s answered=%s controller=%s:%p view=%s:%p "
               "frame=%s fitting=%s preferred=%s\n",
               name, open, kind, afterMs(one).UTF8String,
               NSStringFromClass([controller class]).UTF8String, (__bridge void *)controller,
               NSStringFromClass([view class]).UTF8String, (__bridge void *)view,
               NSStringFromSize(view.frame.size).UTF8String,
               NSStringFromSize(view.fittingSize).UTF8String,
               NSStringFromSize(controller.preferredContentSize).UTF8String);
        printf("LOOK name=%s open=%d kind=%s tree_at_answer=%s tree_after_500ms=%s\n", name, open,
               kind, atAnswer.UTF8String, tree(view, 0).UTF8String);
        printf("LOOK name=%s open=%d kind=%s layers=%s accessibility_children=%lu\n", name, open,
               kind, layers(view.layer, 0).UTF8String,
               (unsigned long)view.accessibilityChildren.count);
        if (remote != nil) {
            printf("LOOK name=%s open=%d kind=%s remote=%s:%p says %s\n", name, open, kind,
                   NSStringFromClass([remote class]).UTF8String, (__bridge void *)remote,
                   remoteSays(remote).UTF8String);
        } else {
            printf("LOOK name=%s open=%d kind=%s remote=none\n", name, open, kind);
        }
        if (!ours) {
            char label[64];
            snprintf(label, sizeof label, "%d-%s-before", open, kind);
            NSBitmapImageRep *before = capture(window, label);
            NSMutableArray<NSNumber *> *values = [NSMutableArray array];
            for (AUParameter *parameter in unit.parameterTree.allParameters) {
                [values addObject:@(parameter.value)];
                float span = parameter.maxValue - parameter.minValue;
                float middle = parameter.minValue + span / 2;
                parameter.value = parameter.value < middle ? parameter.minValue + span * 0.9f
                                                           : parameter.minValue + span * 0.1f;
            }
            pump(400);
            snprintf(label, sizeof label, "%d-%s-after", open, kind);
            NSBitmapImageRep *after = capture(window, label);
            NSUInteger at = 0;
            for (AUParameter *parameter in unit.parameterTree.allParameters) {
                if (at < values.count) {
                    parameter.value = values[at++].floatValue;
                }
            }
            printf("LOOK name=%s open=%d kind=%s colours=%d colours_after=%d pixels_changed=%ld\n",
                   name, open, kind, colours(before), colours(after), differing(before, after));
        }
        [view removeFromSuperview];
        pump(50);
    }
}

// ---------------------------------------------------------------------------------------------

static void runLook(void) {
    int hangs = 0;
    int firsts = 0;
    int firstLate = 0;
    for (int open = 1; open <= opens && hangs < hangsWanted; open++) {
        @autoreleasepool {
            AUAudioUnit *unit = makeUnit();
            if (unit == nil) {
                printf("NOUNIT open=%d\n", open);
                continue;
            }
            NSWindow *window = makeWindow();
            if (open == 1 && !ours) {
                pump(200);
                printf("BASE name=%s colours_of_an_empty_window=%d\n", name,
                       colours(capture(window, "empty")));
            }
            Ask *first = ask(unit);
            if (waitFor(first, 2000)) {
                if (open <= 3 || firsts < hangs + 3) {
                    firsts++;
                    look(window, unit, first, "first", open);
                }
            } else {
                hangs++;
                printf("HANG name=%s open=%d\n", name, open);
                Ask *second = ask(unit);
                waitFor(second, 3000);
                look(window, unit, second, "second", open);
                printf("AFTER name=%s open=%d first=%s\n", name, open, afterMs(first).UTF8String);
                if (answeredAt(first) != 0) {
                    firstLate++;
                }
                // Let go of what was given, and ask once more.
                @synchronized(second) {
                    second.controller = nil;
                }
                pump(500);
                Ask *third = ask(unit);
                waitFor(third, 3000);
                look(window, unit, third, "third-after-letting-go", open);
                AUAudioUnit *other = makeUnit();
                if (other != nil) {
                    Ask *fresh = ask(other);
                    waitFor(fresh, 3000);
                    look(window, other, fresh, "fresh-unit", open);
                }
            }
            [window close];
        }
    }
    printf("SUMMARY name=%s hangs=%d first_looks=%d first_late=%d\n", name, hangs, firsts,
           firstLate);
}

static void runEarly(void) {
    const double delays[4] = {0, 5, 20, 100};
    struct {
        int opens, pending, secondAtOnce, secondBeforeFirst, firstNever, secondNever, same, looked;
    } by[4] = {0};
    for (int open = 1; open <= opens; open++) {
        @autoreleasepool {
            int which = (open - 1) % 4;
            AUAudioUnit *unit = makeUnit();
            if (unit == nil) {
                printf("NOUNIT open=%d\n", open);
                continue;
            }
            NSWindow *window = makeWindow();
            Ask *first = ask(unit);
            while ((now() - first.at) * 1000 < delays[which]) {
                pump(0);
            }
            bool isPending = answeredAt(first) == 0;
            Ask *second = ask(unit);
            waitFor(second, 3000);
            waitFor(first, 5000);
            double firstAt = answeredAt(first);
            double secondAt = answeredAt(second);
            bool isSame = firstAt != 0 && secondAt != 0 && controllerOf(first) == controllerOf(second);
            by[which].opens++;
            if (isPending) {
                by[which].pending++;
                by[which].secondAtOnce += secondAt != 0 && (secondAt - second.at) * 1000 < 2;
                by[which].secondBeforeFirst += secondAt != 0 && (firstAt == 0 || secondAt < firstAt);
                by[which].firstNever += firstAt == 0;
                by[which].secondNever += secondAt == 0;
                by[which].same += isSame;
            }
            printf("EARLY name=%s open=%d after=%.0fms pending=%d first=%s second=%s same=%d\n",
                   name, open, delays[which], isPending, afterMs(first).UTF8String,
                   afterMs(second).UTF8String, isSame);
            // A few looks at what a second request gave while the first was on its way.
            if (isPending && (by[which].looked < 2 || firstAt == 0)) {
                by[which].looked++;
                look(window, unit, second, "early-second", open);
                if (firstAt != 0 && !isSame) {
                    look(window, unit, first, "early-first", open);
                }
            }
            [window close];
        }
    }
    for (int i = 0; i < 4; i++) {
        printf("SUMMARY name=%s after=%.0fms opens=%d first_pending=%d second_at_once=%d "
               "second_before_first=%d first_never=%d second_never=%d same_controller=%d\n",
               name, delays[i], by[i].opens, by[i].pending, by[i].secondAtOnce,
               by[i].secondBeforeFirst, by[i].firstNever, by[i].secondNever, by[i].same);
    }
}

int main(int argc, const char **argv) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    for (int i = 1; i + 1 < argc; i += 2) {
        if (strcmp(argv[i], "--name") == 0) {
            name = argv[i + 1];
        } else if (strcmp(argv[i], "--mode") == 0) {
            mode = argv[i + 1];
        } else if (strcmp(argv[i], "--opens") == 0) {
            opens = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--hangs") == 0) {
            hangsWanted = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--max") == 0) {
            maxSeconds = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--ours") == 0) {
            ours = strcmp(argv[i + 1], "yes") == 0;
        } else if (strcmp(argv[i], "--directory") == 0) {
            directory = argv[i + 1];
        } else {
            fprintf(stderr, "unknown argument %s\n", argv[i]);
            return 2;
        }
    }
    @autoreleasepool {
        printf("RUN name=%s pid=%d mode=%s ours=%d\n", name, getpid(), mode, ours);
        NSApplication *application = [NSApplication sharedApplication];
        if (!ours) {
            [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
            [application finishLaunching];
        }
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)maxSeconds * NSEC_PER_SEC),
                       dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
                         printf("SUMMARY name=%s end=out-of-time\n", name);
                         fflush(stdout);
                         _exit(3);
                       });
        if (strcmp(mode, "early") == 0) {
            runEarly();
        } else {
            runLook();
        }
    }
    return 0;
}
