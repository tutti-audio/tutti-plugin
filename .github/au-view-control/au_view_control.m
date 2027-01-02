// A control for one question: does macOS leave requestViewControllerWithCompletionHandler:
// unanswered by itself? Apple's delay, out of process, with nothing of ours.
//
// One open: a unit (new, or the one kept), a window, the request; if 2 s pass with no answer, the
// same unit is asked again; if that is unanswered for 2 s too, a new unit is asked. The first
// request is waited for until 5 s after it was made.
//
// Lines: HANG (2 s passed), RESULT (what came of it), SUMMARY (the counts of the run).

#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <Cocoa/Cocoa.h>
#import <CoreAudioKit/CoreAudioKit.h>

#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef struct {
    const char *name;
    int opens;
    int maxSeconds;
    bool unitEach;  // a new unit for each open
    bool turned;    // the run loop is turned by hand, and -[NSApplication run] is never called
    bool accessory; // the activation policy is set
    bool shown;     // the window is ordered in, off every screen
    bool callout;   // the request is made from inside a run loop callout, else from the main queue
    bool observe;   // key-value, notification and parameter observers on the unit
    bool read;      // what a host reads of a new unit
    int pauseMs;    // between the window and the request
} ProbeOptions;

static ProbeOptions options = {"plain", 1, 240, true, false, true, true, false, false, false, 0};

static struct {
    int opens;
    int noAnswerIn2s;
    int firstNeverIn5s;
    int firstLate;
    int secondAsked;
    int secondAnswered;
    int freshAsked;
    int freshAnswered;
    int lateFirstAfterSecond;
    int lateFirstBeforeSecond;
    int noUnit;
    int noController;
} counts;

static double now(void) { return [NSProcessInfo processInfo].systemUptime; }

static double epoch(void) { return [[NSDate date] timeIntervalSince1970]; }

static NSString *hostingPids(void) {
    FILE *pipe = popen("pgrep -f AUHostingService | tr '\\n' ','", "r");
    if (pipe == NULL) {
        return @"?";
    }
    char text[512] = {0};
    size_t length = fread(text, 1, sizeof text - 1, pipe);
    pclose(pipe);
    text[length] = 0;
    return [NSString stringWithUTF8String:text] ?: @"?";
}

static void summary(const char *how) {
    printf("SUMMARY name=%s end=%s pid=%d opens=%d no_answer_in_2s=%d first_never_in_5s=%d "
           "first_late=%d second_asked=%d second_answered=%d fresh_asked=%d fresh_answered=%d "
           "late_first_after_second=%d late_first_before_second=%d no_unit=%d no_controller=%d\n",
           options.name, how, getpid(), counts.opens, counts.noAnswerIn2s, counts.firstNeverIn5s,
           counts.firstLate, counts.secondAsked, counts.secondAnswered, counts.freshAsked,
           counts.freshAnswered, counts.lateFirstAfterSecond, counts.lateFirstBeforeSecond,
           counts.noUnit, counts.noController);
    fflush(stdout);
}

// ---------------------------------------------------------------------------------------------
// One request for a view.

@interface Ask : NSObject
@property(nonatomic) int open;
@property(nonatomic) int which;
@property(nonatomic) double at;
// Written by the completion, on whatever thread it comes, under @synchronized.
@property(nonatomic) double answeredAt;
@property(nonatomic) BOOL answeredOnMain;
@property(nonatomic, strong) NSViewController *controller;
// Set once the open is over: an answer from here on is only printed.
@property(nonatomic) BOOL isOver;
@end

@implementation Ask
@end

static Ask *newAsk(int open, int which) {
    Ask *ask = [Ask new];
    ask.open = open;
    ask.which = which;
    return ask;
}

static void request(Ask *ask, AUAudioUnit *unit) {
    ask.at = now();
    [unit requestViewControllerWithCompletionHandler:^(AUViewControllerBase *controller) {
        @synchronized(ask) {
            ask.answeredAt = now();
            ask.answeredOnMain = [NSThread isMainThread];
            if (ask.isOver) {
                printf("VERYLATE pid=%d open=%d ask=%d after=%.0fms\n", getpid(), ask.open,
                       ask.which, (ask.answeredAt - ask.at) * 1000);
            } else {
                ask.controller = controller;
                if (controller == nil) {
                    counts.noController++;
                }
            }
        }
    }];
}

static double answeredAt(Ask *ask) {
    if (ask == nil) {
        return 0;
    }
    @synchronized(ask) {
        return ask.answeredAt;
    }
}

// Made where the options say: in this callout, or from the main queue.
static void askFor(Ask *one, AUAudioUnit *unit) {
    // Set here too, so that the wait has a start before a queued request has run.
    one.at = now();
    if (options.callout) {
        request(one, unit);
    } else {
        dispatch_async(dispatch_get_main_queue(), ^{
          request(one, unit);
        });
    }
}

// ---------------------------------------------------------------------------------------------
// A unit: its instantiation, and what is done to it as a host.

@interface Make : NSObject
@property(nonatomic) double at;
@property(nonatomic) BOOL isDone;
@property(nonatomic, strong) AUAudioUnit *unit;
@property(nonatomic, strong) NSError *error;
@end

@implementation Make
@end

static Make *startMake(void) {
    AudioComponentDescription description = {0};
    description.componentType = kAudioUnitType_Effect;
    description.componentSubType = kAudioUnitSubType_Delay;
    description.componentManufacturer = kAudioUnitManufacturer_Apple;
    Make *make = [Make new];
    make.at = now();
    [AUAudioUnit
        instantiateWithComponentDescription:description
                                    options:kAudioComponentInstantiation_LoadOutOfProcess
                          completionHandler:^(AUAudioUnit *unit, NSError *error) {
                            @synchronized(make) {
                                make.unit = unit;
                                make.error = error;
                                make.isDone = YES;
                            }
                          }];
    return make;
}

static BOOL isMade(Make *make) {
    @synchronized(make) {
        return make.isDone;
    }
}

@interface Watcher : NSObject
@end

@implementation Watcher
- (void)observeValueForKeyPath:(NSString *)keyPath
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
}
- (void)invalidated:(NSNotification *)notification {
    printf("INVALIDATED pid=%d\n", getpid());
}
@end

static NSArray<NSString *> *observedKeys(void) {
    return @[
        @"parameterTree", @"allParameterValues", @"latency", @"tailTime", @"inputBusses",
        @"outputBusses", @"currentPreset"
    ];
}

@interface Held : NSObject
@property(nonatomic, strong) AUAudioUnit *unit;
@property(nonatomic, strong) Watcher *watcher;
@property(nonatomic, strong) AUParameterTree *tree;
@property(nonatomic) AUParameterObserverToken token;
@end

@implementation Held
- (void)dealloc {
    if (self.tree != nil) {
        [self.tree removeParameterObserver:self.token];
    }
    if (self.watcher != nil) {
        for (NSString *key in observedKeys()) {
            [self.unit removeObserver:self.watcher forKeyPath:key];
        }
        [[NSNotificationCenter defaultCenter] removeObserver:self.watcher];
    }
}
@end

static Held *hold(AUAudioUnit *unit) {
    static BOOL isSaid = NO;
    if (!isSaid) {
        isSaid = YES;
        printf("instantiated: in_process=%d\n", (int)[unit isLoadedInProcess]);
    }
    Held *held = [Held new];
    held.unit = unit;
    if (options.observe) {
        held.watcher = [Watcher new];
        for (NSString *key in observedKeys()) {
            [unit addObserver:held.watcher forKeyPath:key options:0 context:NULL];
        }
        [[NSNotificationCenter defaultCenter]
            addObserver:held.watcher
               selector:@selector(invalidated:)
                   name:(__bridge NSString *)kAudioComponentInstanceInvalidationNotification
                 object:nil];
        held.tree = unit.parameterTree;
        if (held.tree != nil) {
            held.token = [held.tree
                tokenByAddingParameterAutomationObserver:^(
                    NSInteger count, const AUParameterAutomationEvent *events) {
                }];
        }
    }
    if (options.read) {
        double sum = 0;
        for (AUParameter *parameter in unit.parameterTree.allParameters) {
            sum += parameter.value;
        }
        NSString *name = unit.componentName;
        NSString *maker = unit.manufacturerName;
        BOOL has = unit.providesUserInterface;
        (void)sum;
        (void)name;
        (void)maker;
        (void)has;
    }
    return held;
}

// ---------------------------------------------------------------------------------------------
// The run.

typedef enum {
    StateIdle,
    StateMaking,
    StateReady,
    StatePausing,
    StateWaiting,
    StateClosing
} ProbeState;

static ProbeState state = StateIdle;
static Held *held;
static Make *make;
static Make *freshMake;
static Held *fresh;
static Ask *first;
static Ask *second;
static Ask *third;
static BOOL isHung;
static double openEpoch;
static double pauseUntil;
static NSWindow *window;
static NSView *container;
static NSView *attached;
static NSMutableArray *kept;

static void makeWindow(void) {
    NSWindowStyleMask style = options.shown
                                  ? NSWindowStyleMaskBorderless
                                  : (NSWindowStyleMaskTitled | NSWindowStyleMaskClosable);
    window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 1000, 800)
                                         styleMask:style
                                           backing:NSBackingStoreBuffered
                                             defer:NO];
    window.releasedWhenClosed = NO;
    NSView *appView = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 1000, 800)];
    [window.contentView addSubview:appView];
    container = [[NSView alloc] initWithFrame:NSMakeRect(0, 799, 1, 1)];
    container.autoresizesSubviews = NO;
    [appView addSubview:container];
    if (options.shown) {
        [window setFrameOrigin:NSMakePoint(-20000, -20000)];
        [window orderFrontRegardless];
    }
}

static void attach(NSViewController *controller) {
    if (controller == nil) {
        return;
    }
    attached = controller.view;
    [container addSubview:attached];
    [container setFrame:NSMakeRect(0, 0, attached.frame.size.width, attached.frame.size.height)];
    [attached setFrameOrigin:NSZeroPoint];
}

static NSString *afterMs(Ask *one) {
    double at = answeredAt(one);
    if (one == nil) {
        return @"-";
    }
    if (at == 0) {
        return @"no";
    }
    return [NSString stringWithFormat:@"%.0fms%s", (at - one.at) * 1000,
                                      one.answeredOnMain ? "(main)" : ""];
}

static void report(void) {
    double firstAt = answeredAt(first);
    double secondAt = answeredAt(second);
    BOOL isNever = firstAt == 0;
    if (isNever) {
        counts.firstNeverIn5s++;
    } else {
        counts.firstLate++;
    }
    if (answeredAt(second) != 0) {
        counts.secondAnswered++;
    }
    if (answeredAt(third) != 0) {
        counts.freshAnswered++;
    }
    const char *order = "first-never";
    if (!isNever && second != nil) {
        if (secondAt == 0 || firstAt < secondAt) {
            order = "first-before-second";
            counts.lateFirstBeforeSecond++;
        } else {
            order = "first-after-second";
            counts.lateFirstAfterSecond++;
        }
    }
    printf("RESULT name=%s pid=%d open=%d t0=%.3f first=%s second=%s order=%s fresh=%s\n",
           options.name, getpid(), counts.opens, openEpoch, afterMs(first).UTF8String,
           afterMs(second).UTF8String, order,
           (third == nil && freshMake != nil) ? "no-unit" : afterMs(third).UTF8String);
}

static void over(Ask *one) {
    if (one == nil) {
        return;
    }
    @synchronized(one) {
        one.isOver = YES;
        one.controller = nil;
    }
}

static NSViewController *controllerOf(Ask *one) {
    if (one == nil) {
        return nil;
    }
    @synchronized(one) {
        return one.controller;
    }
}

static NSViewController *answeredController(void) {
    return controllerOf(first) ?: controllerOf(second) ?: controllerOf(third);
}

static void waitForAnswer(double t) {
    double waited = t - first.at;
    BOOL isFirst = answeredAt(first) != 0;
    if (second == nil) {
        if (isFirst && answeredAt(first) - first.at < 2.0) {
            attach(answeredController());
            state = StateClosing;
            return;
        }
        if (waited >= 2.0) {
            isHung = YES;
            counts.noAnswerIn2s++;
            printf("HANG name=%s pid=%d open=%d t0=%.3f hosts=%s\n", options.name, getpid(),
                   counts.opens, openEpoch, hostingPids().UTF8String);
            counts.secondAsked++;
            second = newAsk(counts.opens, 2);
            askFor(second, held.unit);
        }
        return;
    }
    BOOL isSecond = answeredAt(second) != 0;
    if (!isFirst && !isSecond && freshMake == nil && t - second.at >= 2.0) {
        freshMake = startMake();
    }
    if (freshMake != nil && third == nil && isMade(freshMake) && freshMake.unit != nil) {
        fresh = hold(freshMake.unit);
        counts.freshAsked++;
        third = newAsk(counts.opens, 3);
        askFor(third, fresh.unit);
    }
    BOOL isFirstSettled = isFirst || waited >= 5.0;
    BOOL isSecondSettled = isSecond || t - second.at >= 3.0;
    BOOL isThirdSettled =
        freshMake == nil || (third != nil && (answeredAt(third) != 0 || t - third.at >= 3.0)) ||
        (third == nil && t - freshMake.at >= 5.0);
    if (isFirstSettled && isSecondSettled && isThirdSettled) {
        report();
        attach(answeredController());
        state = StateClosing;
    }
}

static void finish(const char *how) {
    summary(how);
    exit(0);
}

static void step(void) {
    double t = now();
    switch (state) {
    case StateIdle:
        if (counts.opens == options.opens) {
            // A moment for answers that are very late.
            static double end = 0;
            if (end == 0) {
                end = t + (counts.noAnswerIn2s > 0 ? 5.0 : 0.1);
            }
            if (t >= end) {
                finish("done");
            }
            return;
        }
        counts.opens++;
        first = second = third = nil;
        freshMake = nil;
        fresh = nil;
        isHung = NO;
        if (options.unitEach || held == nil) {
            make = startMake();
            state = StateMaking;
        } else {
            state = StateReady;
        }
        return;
    case StateMaking:
        if (isMade(make)) {
            if (make.unit == nil) {
                printf("NOUNIT open=%d error=%s\n", counts.opens,
                       make.error.description.UTF8String ?: "none");
                counts.noUnit++;
                state = StateIdle;
            } else {
                held = hold(make.unit);
                state = StateReady;
            }
        } else if (t - make.at >= 5.0) {
            printf("NOUNIT open=%d no answer to the instantiation in 5 s\n", counts.opens);
            counts.noUnit++;
            state = StateIdle;
        }
        return;
    case StateReady:
        makeWindow();
        pauseUntil = t + options.pauseMs / 1000.0;
        state = StatePausing;
        return;
    case StatePausing:
        if (t >= pauseUntil) {
            openEpoch = epoch();
            first = newAsk(counts.opens, 1);
            askFor(first, held.unit);
            state = StateWaiting;
        }
        return;
    case StateWaiting:
        waitForAnswer(t);
        return;
    case StateClosing:
        [attached removeFromSuperview];
        attached = nil;
        [container removeFromSuperview];
        container = nil;
        [window close];
        window = nil;
        over(first);
        over(second);
        over(third);
        if (isHung) {
            // Kept, so that an answer that is very late can still come.
            if (held != nil) {
                [kept addObject:held];
            }
            if (fresh != nil) {
                [kept addObject:fresh];
            }
        }
        if (options.unitEach) {
            held = nil;
        }
        fresh = nil;
        state = StateIdle;
        return;
    }
}

static bool isSet(const char *value, const char *yes) { return strcmp(value, yes) == 0; }

static void parse(int argc, const char **argv) {
    for (int i = 1; i + 1 < argc; i += 2) {
        const char *key = argv[i];
        const char *value = argv[i + 1];
        if (strcmp(key, "--name") == 0) {
            options.name = value;
        } else if (strcmp(key, "--opens") == 0) {
            options.opens = atoi(value);
        } else if (strcmp(key, "--max") == 0) {
            options.maxSeconds = atoi(value);
        } else if (strcmp(key, "--unit") == 0) {
            options.unitEach = isSet(value, "each");
        } else if (strcmp(key, "--loop") == 0) {
            options.turned = isSet(value, "turned");
        } else if (strcmp(key, "--policy") == 0) {
            options.accessory = isSet(value, "accessory");
        } else if (strcmp(key, "--window") == 0) {
            options.shown = isSet(value, "shown");
        } else if (strcmp(key, "--from") == 0) {
            options.callout = isSet(value, "callout");
        } else if (strcmp(key, "--observe") == 0) {
            options.observe = isSet(value, "yes");
        } else if (strcmp(key, "--read") == 0) {
            options.read = isSet(value, "yes");
        } else if (strcmp(key, "--pause") == 0) {
            options.pauseMs = atoi(value);
        } else {
            fprintf(stderr, "unknown argument %s\n", key);
            exit(2);
        }
    }
    if (argc % 2 == 0) {
        fprintf(stderr, "an argument without a value\n");
        exit(2);
    }
}

int main(int argc, const char **argv) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    parse(argc, argv);
    @autoreleasepool {
        printf("RUN name=%s pid=%d opens=%d unit=%s loop=%s policy=%s window=%s from=%s "
               "observe=%d read=%d pause=%d\n",
               options.name, getpid(), options.opens, options.unitEach ? "each" : "one",
               options.turned ? "turned" : "app", options.accessory ? "accessory" : "none",
               options.shown ? "shown" : "hidden", options.callout ? "callout" : "main-queue",
               options.observe, options.read, options.pauseMs);
        kept = [NSMutableArray new];
        NSApplication *application = [NSApplication sharedApplication];
        if (options.accessory) {
            [application setActivationPolicy:NSApplicationActivationPolicyAccessory];
        }
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,
                                     (int64_t)options.maxSeconds * NSEC_PER_SEC),
                       dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
                         summary("out-of-time");
                         _exit(3);
                       });
        NSTimer *timer = [NSTimer timerWithTimeInterval:0.002
                                                repeats:YES
                                                  block:^(NSTimer *unused) {
                                                    @autoreleasepool {
                                                        step();
                                                    }
                                                  }];
        [[NSRunLoop currentRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
        if (options.turned) {
            for (;;) {
                [[NSRunLoop currentRunLoop]
                       runMode:NSDefaultRunLoopMode
                    beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.010]];
            }
        }
        [application run];
    }
    return 0;
}
