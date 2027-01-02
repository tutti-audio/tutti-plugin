// Can a unit's editor be kept for the life of the unit, and what cures a first view request that is
// never answered? Apple's delay, out of process, with nothing of ours. A view is judged by what is
// on the screen in a shown window: more than 10 colours is a picture.
//
// --mode keep:    (question 1) one request per unit; 30 opens put the same view into a window.
// --mode first:   (question 2) a new unit for each sample, asked at once, 200 ms or 1 s after it is
//                 made, or after its render resources are allocated.
// --mode cure:    (questions 3 and 4) new units until the first request goes unanswered, then one
//                 way of curing it for up to six rounds, then a second unit with the first's state.
// --mode reopen:  (question 3, the 1x1 view) one unit, asked and let go of again and again; each
//                 1x1 view with a remote view in it is watched for 3 s and given the next way.
//
// What a request gives: never (no answer in 1 s), empty (a point each way, no remote view),
// 1x1-remote, blank (has a size, no picture), picture.
// Every count is a line "ROW <key>|<milliseconds or ->"; run.sh adds them up.

#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <Cocoa/Cocoa.h>
#import <CoreAudioKit/CoreAudioKit.h>
#import <QuartzCore/QuartzCore.h>

#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static const char *name = "keep";
static const char *mode = "keep";
static const char *group = "six";
static int count = 6;
static int maxSeconds = 300;
static int variant = 0;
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
// Units and requests.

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

// Waits until `limit` ms after the request was made; true when it is answered with a controller.
static bool waitFor(Ask *one, double limit) {
    while (answeredAt(one) == 0 && (now() - one.at) * 1000 < limit) {
        pump(1);
    }
    @synchronized(one) {
        return one.controller != nil;
    }
}

static double msOf(Ask *one) {
    double at = answeredAt(one);
    return at == 0 ? -1 : (at - one.at) * 1000;
}

// Takes the controller out of `one`, which holds it no more.
static NSViewController *take(Ask *one) {
    @synchronized(one) {
        NSViewController *controller = one.controller;
        one.controller = nil;
        return controller;
    }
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
    if (made == nil) {
        printf("NOUNIT name=%s\n", name);
    }
    return made;
}

static bool allocate(AUAudioUnit *unit) {
    NSError *error = nil;
    unit.maximumFramesToRender = 512;
    bool isDone = [unit allocateRenderResourcesAndReturnError:&error];
    if (!isDone) {
        printf("NOALLOCATE name=%s error=%ld\n", name, (long)error.code);
    }
    return isDone;
}

// ---------------------------------------------------------------------------------------------
// Rendering on a thread of its own.

static float input[2][512];
static float output[2][512];
static atomic_bool isRendering;
static atomic_int renders;
static atomic_int renderFailures;

static void startRendering(AUAudioUnit *unit, dispatch_queue_t queue) {
    AURenderBlock render = unit.renderBlock;
    atomic_store(&isRendering, true);
    atomic_store(&renders, 0);
    atomic_store(&renderFailures, 0);
    dispatch_async(queue, ^{
      AURenderPullInputBlock pull = ^AUAudioUnitStatus(
          AudioUnitRenderActionFlags *flags, const AudioTimeStamp *timestamp,
          AUAudioFrameCount frames, NSInteger bus, AudioBufferList *data) {
        for (UInt32 i = 0; i < data->mNumberBuffers && i < 2; i++) {
            if (data->mBuffers[i].mData == NULL) {
                data->mBuffers[i].mData = input[i];
            } else {
                memcpy(data->mBuffers[i].mData, input[i], frames * sizeof(float));
            }
        }
        return noErr;
      };
      struct {
          AudioBufferList list;
          AudioBuffer second;
      } buffers;
      AudioTimeStamp time = {0};
      time.mFlags = kAudioTimeStampSampleTimeValid;
      while (atomic_load(&isRendering)) {
          @autoreleasepool {
              AudioBufferList *list = &buffers.list;
              list->mNumberBuffers = 2;
              for (int i = 0; i < 2; i++) {
                  list->mBuffers[i].mNumberChannels = 1;
                  list->mBuffers[i].mDataByteSize = 512 * sizeof(float);
                  list->mBuffers[i].mData = output[i];
              }
              AudioUnitRenderActionFlags flags = 0;
              AUAudioUnitStatus status = render(&flags, &time, 512, 0, list, pull);
              atomic_fetch_add(status == noErr ? &renders : &renderFailures, 1);
              time.mSampleTime += 512;
          }
          usleep(10000);
      }
    });
}

static void stopRendering(dispatch_queue_t queue) {
    atomic_store(&isRendering, false);
    dispatch_sync(queue, ^{
                  });
}

// ---------------------------------------------------------------------------------------------
// What a view is and shows.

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

static int colours(NSWindow *window) {
    char path[1024];
    char command[1200];
    snprintf(path, sizeof path, "%s/%s-%d.png", directory, name, getpid());
    unlink(path);
    snprintf(command, sizeof command, "screencapture -x -o -l %ld '%s' 2>/dev/null",
             (long)window.windowNumber, path);
    if (system(command) != 0) {
        return -1;
    }
    NSData *data = [NSData dataWithContentsOfFile:[NSString stringWithUTF8String:path]];
    NSBitmapImageRep *image = data == nil ? nil : [NSBitmapImageRep imageRepWithData:data];
    if (image == nil) {
        return -1;
    }
    NSMutableSet *seen = [NSMutableSet set];
    for (NSInteger y = 0; y < image.pixelsHigh && seen.count <= 100; y += 3) {
        for (NSInteger x = 0; x < image.pixelsWide && seen.count <= 100; x += 3) {
            NSUInteger sample[8] = {0};
            [image getPixel:sample atX:x y:y];
            [seen addObject:@(((unsigned long long)sample[0] << 32) ^
                              ((unsigned long long)sample[1] << 16) ^ sample[2])];
        }
    }
    return (int)seen.count;
}

// A window of this process, each in a place of its own on the screen; shown or never shown.
static NSWindow *makeWindow(bool isShown) {
    NSRect place = NSMakeRect(5 + (variant % 2) * 500, (variant / 2 % 3) * 255, 490, 255);
    NSWindow *window = [[NSWindow alloc] initWithContentRect:place
                                                   styleMask:NSWindowStyleMaskBorderless
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    window.releasedWhenClosed = NO;
    window.contentView.wantsLayer = YES;
    if (isShown) {
        [window orderFrontRegardless];
    }
    return window;
}

// Puts `view` into the shown `window` and looks until there is a picture or `limit` ms have
// passed. Says after how long the picture was there, or -1.
static double pictureIn(NSWindow *window, NSView *view, double limit) {
    double began = now();
    double found = -1;
    // Above the other windows of this place.
    [window orderFrontRegardless];
    [window.contentView addSubview:view];
    [view setFrameOrigin:NSZeroPoint];
    pump(60);
    do {
        @autoreleasepool {
            if (colours(window) > 10) {
                found = (now() - began) * 1000;
            }
        }
        if (found < 0) {
            pump(60);
        }
    } while (found < 0 && (now() - began) * 1000 < limit);
    return found;
}

static bool isSmall(NSView *view) {
    return view.frame.size.width <= 1 && view.frame.size.height <= 1;
}

// What the controller of an answer is. One with a size is put into a shown window and out again.
static const char *classify(NSViewController *controller) {
    if (controller == nil) {
        return "never";
    }
    NSView *view = controller.view;
    if (isSmall(view)) {
        return remoteView(view) != nil ? "1x1-remote" : "empty";
    }
    NSWindow *window = makeWindow(true);
    double found = pictureIn(window, view, 1500);
    [view removeFromSuperview];
    [window close];
    pump(20);
    return found < 0 ? "blank" : "picture";
}

// ---------------------------------------------------------------------------------------------
// Question 1.

static void keep(void) {
    const char *ways[4] = {"new-window", "after-2s-out", "other-window", "while-rendering"};
    dispatch_queue_t queue = dispatch_queue_create("render", DISPATCH_QUEUE_SERIAL);
    int kept = 0;
    for (int made = 0; kept < count && made < count * 3; made++) {
        @autoreleasepool {
            AUAudioUnit *unit = makeUnit();
            if (unit == nil) {
                continue;
            }
            Ask *first = ask(unit);
            waitFor(first, 1000);
            NSViewController *controller = take(first);
            const char *got = classify(controller);
            printf("ROW q=1 keep: the one request of a unit = %s|%.0f\n", got, msOf(first));
            if (strcmp(got, "picture") != 0) {
                continue;
            }
            kept++;
            NSView *view = controller.view;
            NSWindow *two[2] = {makeWindow(true), makeWindow(true)};
            for (int open = 0; open < 30; open++) {
                int way = open < 10 ? 0 : open < 15 ? 1 : open < 20 ? 2 : 3;
                if (open == 20) {
                    if (allocate(unit)) {
                        startRendering(unit, queue);
                        pump(100);
                    }
                }
                @autoreleasepool {
                    if (way == 1) {
                        pump(2000);
                    }
                    NSWindow *window = way == 2 ? two[open % 2] : makeWindow(true);
                    double found = pictureIn(window, view, 2000);
                    printf("ROW q=1 keep: open %s = %s|%.0f\n", ways[way],
                           found < 0 ? "BLANK" : "picture", found);
                    if (found < 0) {
                        printf("BLANK name=%s unit=%d open=%d frame=%.0fx%.0f remote=%d\n", name,
                               made, open, view.frame.size.width, view.frame.size.height,
                               remoteView(view) != nil);
                    }
                    [view removeFromSuperview];
                    if (way != 2) {
                        [window close];
                    }
                    pump(20);
                }
            }
            if (atomic_load(&isRendering)) {
                stopRendering(queue);
                printf("ROW q=1 keep: rendering meanwhile = %s|-\n",
                       atomic_load(&renders) > 0 && atomic_load(&renderFailures) == 0
                           ? "every block rendered"
                           : atomic_load(&renders) > 0 ? "some blocks failed" : "no block rendered");
                [unit deallocateRenderResources];
            } else {
                printf("ROW q=1 keep: rendering meanwhile = did not start|-\n");
            }
            [two[0] close];
            [two[1] close];
        }
        pump(20);
    }
}

// ---------------------------------------------------------------------------------------------
// Question 2.

static void first(void) {
    const char *ways[4] = {"at once", "after 200 ms", "after 1 s", "after allocate"};
    for (int i = 0; i < count * 4; i++) {
        int way = (i + variant) % 4;
        @autoreleasepool {
            AUAudioUnit *unit = makeUnit();
            if (unit == nil) {
                continue;
            }
            if (way == 1) {
                pump(200);
            } else if (way == 2) {
                pump(1000);
            } else if (way == 3 && !allocate(unit)) {
                continue;
            }
            Ask *one = ask(unit);
            waitFor(one, 1000);
            @autoreleasepool {
                NSViewController *controller = take(one);
                const char *got = classify(controller);
                printf("ROW q=2 first request, %s process(es), %s = %s|%.0f\n", group, ways[way],
                       got, controller == nil ? -1 : msOf(one));
            }
            if (way == 3) {
                [unit deallocateRenderResources];
            }
        }
        pump(20);
    }
}

// ---------------------------------------------------------------------------------------------
// Questions 3 and 4.

static const char *cures[5] = {"(a) read only", "(b) kept 300 ms, no window",
                               "(c) hidden window, at once out", "(d) hidden window, 300 ms",
                               "(e) shown window, 300 ms"};

// Does to the view of `controller` what the way does, before the controller is let go of.
static void treat(NSViewController *controller, int way) {
    @autoreleasepool {
        NSView *view = controller.view;
        if (way == 1) {
            pump(300);
        } else if (way >= 2) {
            NSWindow *window = makeWindow(way == 4);
            [window.contentView addSubview:view];
            if (way >= 3) {
                pump(300);
            }
            [view removeFromSuperview];
            [window close];
        }
    }
}

// Asks, waits 1 s, says what came, does the way to what is no picture, lets go of it and says
// whether it went. Returns what came.
static const char *askAndTreat(AUAudioUnit *unit, int way, const char *key) {
    const char *got = "never";
    __weak NSViewController *weak = nil;
    __weak NSView *weakView = nil;
    @autoreleasepool {
        Ask *one = ask(unit);
        waitFor(one, 1000);
        NSViewController *controller = take(one);
        got = classify(controller);
        printf("ROW %s = %s|%.0f\n", key, got, controller == nil ? -1 : msOf(one));
        weak = controller;
        weakView = controller.viewLoaded ? controller.view : nil;
        if (controller != nil && strcmp(got, "1x1-remote") == 0) {
            pump(3000);
            printf("ROW q=3 a 1x1 remote view watched for 3 s, no window = %s|-\n",
                   isSmall(controller.view) ? "still 1x1" : "grew");
        }
        if (controller != nil && strcmp(got, "picture") != 0) {
            treat(controller, way);
        }
        controller = nil;
    }
    pump(200);
    if (strcmp(got, "never") != 0 && strcmp(got, "picture") != 0) {
        @autoreleasepool {
            printf("ROW q=3 way %s, after letting go of %s: controller %s, view %s|-\n", cures[way],
                   got, weak != nil ? "still there" : "gone",
                   weakView != nil ? "still there" : "gone");
        }
    }
    return got;
}

static void cure(void) {
    int hangs = 0;
    for (int made = 0; hangs < count * 5 && made < 2000; made++) {
        @autoreleasepool {
            AUAudioUnit *unit = makeUnit();
            if (unit == nil) {
                continue;
            }
            Ask *one = ask(unit);
            if (waitFor(one, 1000)) {
                take(one);
                printf("ROW q=3 first requests made looking for a hang = answered|-\n");
                continue;
            }
            printf("ROW q=3 first requests made looking for a hang = never|-\n");
            int way = (variant + hangs) % 5;
            hangs++;
            int cured = 0;
            for (int round = 1; round <= 6 && cured == 0; round++) {
                char key[160];
                snprintf(key, sizeof key, "q=3 way %s, round %d", cures[way], round);
                if (strcmp(askAndTreat(unit, way, key), "picture") == 0) {
                    cured = round;
                }
            }
            if (cured > 0) {
                printf("ROW q=3 way %s, TOTAL = picture by round %d|-\n", cures[way], cured);
            } else {
                printf("ROW q=3 way %s, TOTAL = no picture in 6 rounds|-\n", cures[way]);
            }

            // Question 4.
            @autoreleasepool {
                NSDictionary *state = unit.fullState;
                AUAudioUnit *second = makeUnit();
                if (second != nil) {
                    if (state != nil) {
                        second.fullState = state;
                    }
                    Ask *its = ask(second);
                    waitFor(its, 1000);
                    NSViewController *controller = take(its);
                    const char *got = classify(controller);
                    printf("ROW q=4 second unit with the first's fullState (%s), its first request"
                           " = %s|%.0f\n",
                           state != nil ? "given" : "nil", got,
                           controller == nil ? -1 : msOf(its));
                }
            }
        }
        pump(20);
    }
}

// ---------------------------------------------------------------------------------------------
// Question 3, the 1x1 view with a remote view in it, which comes to units asked before.

static void reopen(void) {
    AUAudioUnit *unit = makeUnit();
    int seen = 0;
    int lastWay = -1;
    for (int open = 0; unit != nil && open < count; open++) {
        @autoreleasepool {
            Ask *one = ask(unit);
            waitFor(one, 1000);
            NSViewController *controller = take(one);
            const char *got = classify(controller);
            printf("ROW q=3 one unit asked again and again = %s|%.0f\n", got,
                   controller == nil ? -1 : msOf(one));
            if (lastWay >= 0) {
                printf("ROW q=3 the request after a 1x1 remote view given %s = %s|-\n",
                       lastWay == 5 ? "a frame" : cures[lastWay], got);
                lastWay = -1;
            }
            if (controller != nil && strcmp(got, "1x1-remote") == 0) {
                pump(3000);
                printf("ROW q=3 a 1x1 remote view watched for 3 s, no window = %s|-\n",
                       isSmall(controller.view) ? "still 1x1" : "grew");
                int way = (variant + seen) % 6;
                seen++;
                if (way == 5) {
                    NSWindow *window = makeWindow(true);
                    [controller.view setFrameSize:NSMakeSize(484, 255)];
                    double found = pictureIn(window, controller.view, 3000);
                    printf("ROW q=3 a 1x1 remote view given a frame of 484x255 in a shown window"
                           " = %s|%.0f\n",
                           found < 0 ? "no picture" : "picture", found);
                    [controller.view removeFromSuperview];
                    [window close];
                } else {
                    treat(controller, way);
                }
                lastWay = way;
            } else if (controller != nil && strcmp(got, "picture") != 0) {
                treat(controller, 4);
            }
            controller = nil;
        }
        pump(200);
    }
}

// ---------------------------------------------------------------------------------------------

int main(int argc, const char **argv) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    for (int i = 1; i + 1 < argc; i += 2) {
        if (strcmp(argv[i], "--name") == 0) {
            name = argv[i + 1];
        } else if (strcmp(argv[i], "--mode") == 0) {
            mode = argv[i + 1];
        } else if (strcmp(argv[i], "--group") == 0) {
            group = argv[i + 1];
        } else if (strcmp(argv[i], "--count") == 0) {
            count = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--max") == 0) {
            maxSeconds = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--variant") == 0) {
            variant = atoi(argv[i + 1]);
        } else if (strcmp(argv[i], "--directory") == 0) {
            directory = argv[i + 1];
        } else {
            fprintf(stderr, "unknown argument %s\n", argv[i]);
            return 2;
        }
    }
    for (int i = 0; i < 512; i++) {
        input[0][i] = input[1][i] = (i % 100) / 1000.0f;
    }
    @autoreleasepool {
        printf("RUN name=%s pid=%d mode=%s count=%d\n", name, getpid(), mode, count);
        NSApplication *application = [NSApplication sharedApplication];
        [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [application finishLaunching];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)maxSeconds * NSEC_PER_SEC),
                       dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
                         printf("END name=%s out-of-time\n", name);
                         fflush(stdout);
                         _exit(3);
                       });
        if (strcmp(mode, "keep") == 0) {
            keep();
        } else if (strcmp(mode, "first") == 0) {
            first();
        } else if (strcmp(mode, "cure") == 0) {
            cure();
        } else if (strcmp(mode, "reopen") == 0) {
            reopen();
        } else {
            fprintf(stderr, "unknown mode %s\n", mode);
            return 2;
        }
        printf("END name=%s done\n", name);
    }
    return 0;
}
