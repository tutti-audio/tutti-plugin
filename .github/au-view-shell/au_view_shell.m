// A second request after a first that is never answered gives at once a view with nothing in it (a
// "shell"). Does letting go of it help, and can it be told early? Apple's delay, out of process,
// with nothing of ours.
//
// --mode fresh:  one unit for each open.
// --mode single: one unit for all the opens.
//
// Every other open asks a second time at once ("peek"), which hands back the controller the unit
// has, and the shape of its view is sampled 0, 1, 5, 20, 50 and 100 ms after the first request.
// A first request unanswered after 1 s is a hang. Then, by turns:
//   looked: ask again, put what comes into the window and look at it, let go of it, ask a third
//           time, look; if that is no real view, a fourth time; then a new unit.
//   unread: the same, but the second controller is let go of without its view being asked for.
//   waited: ask nothing, turn the loop 2 s, and go on as `looked` does.
//
// A shape is <frame>/<preferred>/<subviews>. Lines: OPEN, HANG, ASK, LOOK, SUMMARY.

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

static const char *name = "shell";
static const char *mode = "fresh";
static int opens = 60;
static int maxSeconds = 300;
static int firstVariant = 0;
static const char *directory = ".";

static double now(void) { return [NSProcessInfo processInfo].systemUptime; }

// Takes one event as -[NSApplication run] does, waiting at most `wait` seconds for it.
static void turn(double wait) {
    @autoreleasepool {
        NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                            untilDate:[NSDate dateWithTimeIntervalSinceNow:wait]
                                               inMode:NSDefaultRunLoopMode
                                              dequeue:YES];
        if (event != nil) {
            [NSApp sendEvent:event];
        }
    }
}

static void pump(double milliseconds) {
    double until = now() + milliseconds / 1000.0;
    do {
        turn(0.002);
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

static NSWindow *makeWindow(void) {
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(40, 40, 700, 500)
                                                   styleMask:NSWindowStyleMaskBorderless
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    window.releasedWhenClosed = NO;
    window.contentView.wantsLayer = YES;
    [window orderFrontRegardless];
    return window;
}

static NSString *shape(NSViewController *controller) {
    if (controller == nil) {
        return @"-";
    }
    NSView *view = controller.view;
    return [NSString stringWithFormat:@"%.0fx%.0f/%.0fx%.0f/%lu", view.frame.size.width,
                                      view.frame.size.height, controller.preferredContentSize.width,
                                      controller.preferredContentSize.height,
                                      (unsigned long)view.subviews.count];
}

// A view with something in it and a size of its own.
static bool isReal(NSViewController *controller) {
    return controller != nil && controller.view.subviews.count > 0 &&
           controller.preferredContentSize.width > 0;
}

// Puts the view of `one` into the window, says what it is, and takes it out again; true when it is
// a real one.
static bool look(NSWindow *window, Ask *one, const char *kind, int open) {
    bool real = false;
    @autoreleasepool {
        NSViewController *controller = controllerOf(one);
        if (controller == nil) {
            printf("LOOK name=%s open=%d kind=%s answered=%s controller=nil\n", name, open, kind,
                   afterMs(one).UTF8String);
            return false;
        }
        NSString *atAnswer = shape(controller);
        NSView *view = controller.view;
        [window.contentView addSubview:view];
        [view setFrameOrigin:NSZeroPoint];
        pump(300);
        NSView *remote = remoteView(view);
        char label[64];
        snprintf(label, sizeof label, "%d-%s", open, kind);
        int shown = colours(capture(window, label));
        real = isReal(controller);
        printf("LOOK name=%s open=%d kind=%s answered=%s controller=%p shape_at_answer=%s "
               "shape=%s fitting=%s real=%d remote=%d children=%lu colours=%d\n",
               name, open, kind, afterMs(one).UTF8String, (__bridge void *)controller,
               atAnswer.UTF8String, shape(controller).UTF8String,
               NSStringFromSize(view.fittingSize).UTF8String, real, remote != nil,
               (unsigned long)view.accessibilityChildren.count, shown);
        printf("LOOK name=%s open=%d kind=%s tree=%s\n", name, open, kind, tree(view, 0).UTF8String);
        [view removeFromSuperview];
        pump(20);
    }
    return real;
}

// Lets go of the controller `one` was given, turns the loop, and says whether it went.
static void letGo(Ask *one, int open, const char *kind) {
    __weak NSViewController *weak = nil;
    __weak NSView *weakView = nil;
    @autoreleasepool {
        @synchronized(one) {
            weak = one.controller;
            one.controller = nil;
        }
    }
    pump(200);
    @autoreleasepool {
        weakView = weak.isViewLoaded ? weak.view : nil;
        printf("ASK name=%s open=%d let_go_of=%s controller_still_there=%d view_still_there=%d\n",
               name, open, kind, weak != nil, weakView != nil);
    }
}

// Asks, waits 2 s, and says when the answer came.
static Ask *askAgain(AUAudioUnit *unit, int open, const char *kind) {
    Ask *one = ask(unit);
    waitFor(one, 2000);
    printf("ASK name=%s open=%d kind=%s answered=%s\n", name, open, kind, afterMs(one).UTF8String);
    return one;
}

static const char *variants[3] = {"looked", "unread", "waited"};

static void hang(NSWindow *window, AUAudioUnit *unit, Ask *first, int open, int variant) {
    printf("HANG name=%s open=%d variant=%s\n", name, open, variants[variant]);
    if (variant == 2) {
        pump(2000);
    }
    Ask *second = askAgain(unit, open, "second");
    if (variant != 1) {
        look(window, second, "second", open);
    }
    letGo(second, open, "second");
    Ask *third = askAgain(unit, open, "third");
    bool real = look(window, third, "third", open);
    if (!real) {
        letGo(third, open, "third");
        Ask *fourth = askAgain(unit, open, "fourth");
        look(window, fourth, "fourth", open);
    }
    AUAudioUnit *other = makeUnit();
    if (other != nil) {
        Ask *fresh = askAgain(other, open, "fresh-unit");
        look(window, fresh, "fresh-unit", open);
    }
    printf("ASK name=%s open=%d first_at_the_end=%s\n", name, open, afterMs(first).UTF8String);
}

static void run(void) {
    const double samples[6] = {0, 1, 5, 20, 50, 100};
    bool isSingle = strcmp(mode, "single") == 0;
    AUAudioUnit *only = nil;
    int hangs = 0;
    int peeks = 0;
    int peekHangs = 0;
    int plain = 0;
    int plainHangs = 0;
    for (int open = 1; open <= opens; open++) {
        @autoreleasepool {
            AUAudioUnit *unit = nil;
            if (isSingle) {
                if (only == nil) {
                    only = makeUnit();
                }
                unit = only;
            } else {
                unit = makeUnit();
            }
            if (unit == nil) {
                printf("NOUNIT open=%d\n", open);
                continue;
            }
            NSWindow *window = makeWindow();
            bool isPeek = open % 2 == 0;
            Ask *first = ask(unit);
            Ask *peek = nil;
            NSMutableString *sampled = [NSMutableString string];
            if (isPeek) {
                peek = ask(unit);
                for (int i = 0; i < 6; i++) {
                    while ((now() - first.at) * 1000 < samples[i]) {
                        turn(0);
                    }
                    @autoreleasepool {
                        [sampled appendFormat:@" at%.0f=%@%s", samples[i], shape(controllerOf(peek)),
                                              answeredAt(first) != 0 ? "(answered)" : ""];
                    }
                }
            }
            bool isAnswered = waitFor(first, 1000);
            @autoreleasepool {
                printf("OPEN name=%s open=%d peek=%d first=%s at_end=%s same=%d%s\n", name, open,
                       isPeek, afterMs(first).UTF8String,
                       shape(controllerOf(isAnswered ? first : peek)).UTF8String,
                       peek != nil && isAnswered && controllerOf(peek) == controllerOf(first),
                       sampled.UTF8String);
            }
            peeks += isPeek;
            plain += !isPeek;
            if (!isAnswered) {
                peekHangs += isPeek;
                plainHangs += !isPeek;
                // The peek holds the controller the unit has: let go of it before asking again.
                if (peek != nil) {
                    if ((firstVariant + hangs) % 3 == 0) {
                        look(window, peek, "peek", open);
                    }
                    letGo(peek, open, "peek");
                }
                hang(window, unit, first, open, (firstVariant + hangs) % 3);
                hangs++;
            } else if (isSingle || open <= 4) {
                look(window, first, "first", open);
            }
            if (peek != nil) {
                @synchronized(peek) {
                    peek.controller = nil;
                }
            }
            @synchronized(first) {
                first.controller = nil;
            }
            [window close];
        }
        pump(20);
    }
    printf("SUMMARY name=%s mode=%s peek_opens=%d peek_hangs=%d plain_opens=%d plain_hangs=%d\n",
           name, mode, peeks, peekHangs, plain, plainHangs);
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
        } else if (strcmp(argv[i], "--max") == 0) {
            maxSeconds = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--variant") == 0) {
            firstVariant = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--directory") == 0) {
            directory = argv[i + 1];
        } else {
            fprintf(stderr, "unknown argument %s\n", argv[i]);
            return 2;
        }
    }
    @autoreleasepool {
        printf("RUN name=%s pid=%d mode=%s\n", name, getpid(), mode);
        NSApplication *application = [NSApplication sharedApplication];
        [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [application finishLaunching];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)maxSeconds * NSEC_PER_SEC),
                       dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
                         printf("SUMMARY name=%s end=out-of-time\n", name);
                         fflush(stdout);
                         _exit(3);
                       });
        run();
    }
    return 0;
}
