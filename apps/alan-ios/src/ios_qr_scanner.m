#import <AVFoundation/AVFoundation.h>
#import <QuartzCore/QuartzCore.h>
#import <UIKit/UIKit.h>

typedef void (*AlanQrScanCallback)(void *ctx, int status, const char *utf8_text);

static const int ALAN_QR_STATUS_CANCELLED = 0;
static const int ALAN_QR_STATUS_SCANNED = 1;
static const int ALAN_QR_STATUS_ERROR = 2;

@interface AlanQrScannerViewController : UIViewController <AVCaptureMetadataOutputObjectsDelegate>
@property(nonatomic, assign) void *callbackCtx;
@property(nonatomic, assign) AlanQrScanCallback callback;
@property(nonatomic, assign) BOOL completed;
@property(nonatomic, assign) BOOL dismissingWithOutcome;
@property(nonatomic, strong) AVCaptureSession *captureSession;
@property(nonatomic, strong) AVCaptureMetadataOutput *metadataOutput;
@property(nonatomic, strong) AVCaptureVideoPreviewLayer *previewLayer;
@property(nonatomic, strong) dispatch_queue_t sessionQueue;
@end

@implementation AlanQrScannerViewController

- (instancetype)initWithContext:(void *)ctx
                       callback:(AlanQrScanCallback)cb
                 captureSession:(AVCaptureSession *)session
                 metadataOutput:(AVCaptureMetadataOutput *)output {
    self = [super initWithNibName:nil bundle:nil];
    if (self) {
        _callbackCtx = ctx;
        _callback = cb;
        _completed = NO;
        _dismissingWithOutcome = NO;
        _captureSession = session;
        _metadataOutput = output;
        _sessionQueue = dispatch_queue_create("systems.thinksmart.alan.ios.qr", DISPATCH_QUEUE_SERIAL);
        self.modalPresentationStyle = UIModalPresentationFullScreen;
    }
    return self;
}

- (void)dealloc {
    // Guarantee Rust's boxed oneshot/sync_channel sender is always reclaimed even if UIKit
    // tears down or skips presentation of this view controller without viewDidDisappear:.
    if (!_completed && _callback != NULL) {
        _completed = YES;
        AlanQrScanCallback cb = _callback;
        void *ctx = _callbackCtx;
        _callback = NULL;
        _callbackCtx = NULL;
        cb(ctx, ALAN_QR_STATUS_CANCELLED, NULL);
    }
    AVCaptureSession *session = _captureSession;
    _captureSession = nil;
    if (session != nil && session.isRunning) {
        dispatch_queue_t q = _sessionQueue;
        if (q != nil) {
            dispatch_async(q, ^{
                [session stopRunning];
            });
        }
    }
}

- (void)finishWithStatus:(int)status text:(NSString *_Nullable)text {
    dispatch_block_t deliver = ^{
        if (self.completed) {
            return;
        }
        self.completed = YES;
        AVCaptureSession *session = self.captureSession;
        self.captureSession = nil;
        self.metadataOutput = nil;
        if (session != nil && session.isRunning) {
            dispatch_async(self.sessionQueue, ^{
                [session stopRunning];
            });
        }
        AlanQrScanCallback cb = self.callback;
        void *ctx = self.callbackCtx;
        self.callback = NULL;
        self.callbackCtx = NULL;
        const char *utf8 = text ? [text UTF8String] : NULL;
        if (cb != NULL) {
            cb(ctx, status, utf8);
        }
    };
    if ([NSThread isMainThread]) {
        deliver();
    } else {
        dispatch_async(dispatch_get_main_queue(), deliver);
    }
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = [UIColor blackColor];

    AVCaptureSession *session = self.captureSession;
    if (session == nil || self.metadataOutput == nil) {
        [self dismissWithStatus:ALAN_QR_STATUS_ERROR
                           text:@"Camera scanner session was not initialized."];
        return;
    }
    [self.metadataOutput setMetadataObjectsDelegate:self queue:dispatch_get_main_queue()];

    AVCaptureVideoPreviewLayer *preview = [AVCaptureVideoPreviewLayer layerWithSession:session];
    preview.videoGravity = AVLayerVideoGravityResizeAspectFill;
    preview.frame = self.view.bounds;
    [self.view.layer addSublayer:preview];
    self.previewLayer = preview;

    [self setupOverlayChrome];

    dispatch_async(self.sessionQueue, ^{
        [session startRunning];
    });
}

- (void)setupOverlayChrome {
    UIView *reticle = [[UIView alloc] init];
    reticle.translatesAutoresizingMaskIntoConstraints = NO;
    reticle.userInteractionEnabled = NO;
    reticle.backgroundColor = [UIColor clearColor];
    reticle.layer.cornerRadius = 24.0;
    reticle.layer.borderWidth = 2.5;
    reticle.layer.borderColor = [[UIColor whiteColor] colorWithAlphaComponent:0.9].CGColor;
    [self.view addSubview:reticle];

    UIButtonConfiguration *cancelCfg = [UIButtonConfiguration plainButtonConfiguration];
    cancelCfg.title = @"Cancel";
    cancelCfg.baseForegroundColor = [UIColor whiteColor];
    cancelCfg.contentInsets = NSDirectionalEdgeInsetsMake(0.0, 18.0, 0.0, 18.0);
    cancelCfg.titleTextAttributesTransformer = ^NSDictionary<NSAttributedStringKey, id> *(
        NSDictionary<NSAttributedStringKey, id> *incoming) {
        NSMutableDictionary<NSAttributedStringKey, id> *out = [incoming mutableCopy];
        out[NSFontAttributeName] = [UIFont systemFontOfSize:16.0 weight:UIFontWeightSemibold];
        return out;
    };
    UIButton *cancelBtn = [UIButton buttonWithConfiguration:cancelCfg primaryAction:nil];
    cancelBtn.translatesAutoresizingMaskIntoConstraints = NO;
    cancelBtn.backgroundColor = [[UIColor blackColor] colorWithAlphaComponent:0.55];
    cancelBtn.layer.cornerRadius = 22.0;
    cancelBtn.clipsToBounds = YES;
    [cancelBtn addTarget:self action:@selector(onCancelTap) forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:cancelBtn];

    UILabel *hint = [[UILabel alloc] init];
    hint.translatesAutoresizingMaskIntoConstraints = NO;
    hint.text = @"Point at the Alan pairing QR code";
    hint.textColor = [UIColor whiteColor];
    hint.font = [UIFont systemFontOfSize:15.0 weight:UIFontWeightMedium];
    hint.textAlignment = NSTextAlignmentCenter;
    hint.backgroundColor = [[UIColor blackColor] colorWithAlphaComponent:0.55];
    hint.layer.cornerRadius = 18.0;
    hint.clipsToBounds = YES;
    [self.view addSubview:hint];

    UILayoutGuide *safe = self.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
        [reticle.centerXAnchor constraintEqualToAnchor:self.view.centerXAnchor],
        [reticle.centerYAnchor constraintEqualToAnchor:self.view.centerYAnchor constant:-20.0],
        [reticle.widthAnchor constraintEqualToConstant:248.0],
        [reticle.heightAnchor constraintEqualToConstant:248.0],

        [cancelBtn.topAnchor constraintEqualToAnchor:safe.topAnchor constant:12.0],
        [cancelBtn.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor constant:-16.0],
        [cancelBtn.heightAnchor constraintEqualToConstant:44.0],

        [hint.centerXAnchor constraintEqualToAnchor:self.view.centerXAnchor],
        [hint.topAnchor constraintEqualToAnchor:reticle.bottomAnchor constant:24.0],
        [hint.widthAnchor constraintGreaterThanOrEqualToConstant:256.0],
        [hint.heightAnchor constraintEqualToConstant:36.0],
    ]];
}

- (void)viewDidLayoutSubviews {
    [super viewDidLayoutSubviews];
    self.previewLayer.frame = self.view.bounds;
}

- (void)viewDidDisappear:(BOOL)animated {
    [super viewDidDisappear:animated];
    if (!self.dismissingWithOutcome && (self.isBeingDismissed || self.presentingViewController == nil)) {
        [self finishWithStatus:ALAN_QR_STATUS_CANCELLED text:nil];
    }
}

- (void)onCancelTap {
    [self dismissWithStatus:ALAN_QR_STATUS_CANCELLED text:nil];
}

- (void)dismissWithStatus:(int)status text:(NSString *_Nullable)text {
    if (self.dismissingWithOutcome || self.completed) {
        return;
    }
    self.dismissingWithOutcome = YES;
    if (self.presentingViewController != nil) {
        [self dismissViewControllerAnimated:YES
                                 completion:^{
                                     [self finishWithStatus:status text:text];
                                 }];
    } else {
        [self finishWithStatus:status text:text];
    }
}

- (void)captureOutput:(AVCaptureOutput *)output
    didOutputMetadataObjects:(NSArray<__kindof AVMetadataObject *> *)metadataObjects
              fromConnection:(AVCaptureConnection *)connection {
    if (self.completed) {
        return;
    }
    for (AVMetadataObject *obj in metadataObjects) {
        if (![obj isKindOfClass:[AVMetadataMachineReadableCodeObject class]]) {
            continue;
        }
        AVMetadataMachineReadableCodeObject *codeObj = (AVMetadataMachineReadableCodeObject *)obj;
        NSString *value = [codeObj.stringValue stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
        if (value.length == 0) {
            continue;
        }
        UINotificationFeedbackGenerator *haptic = [[UINotificationFeedbackGenerator alloc] init];
        [haptic notificationOccurred:UINotificationFeedbackTypeSuccess];
        [self dismissWithStatus:ALAN_QR_STATUS_SCANNED text:value];
        return;
    }
}

@end

static UIViewController *_Nullable alan_find_top_view_controller(void) {
    UIApplication *app = [UIApplication sharedApplication];
    UIWindow *keyWindow = nil;
    for (UIScene *scene in app.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        UIWindowScene *windowScene = (UIWindowScene *)scene;
        for (UIWindow *window in windowScene.windows) {
            if (window.isKeyWindow && window.rootViewController != nil) {
                keyWindow = window;
                break;
            }
            if (keyWindow == nil && window.rootViewController != nil) {
                keyWindow = window;
            }
        }
        if (keyWindow.isKeyWindow) {
            break;
        }
    }
    UIViewController *top = keyWindow.rootViewController;
    while (top.presentedViewController != nil && !top.presentedViewController.isBeingDismissed) {
        top = top.presentedViewController;
    }
    return top;
}

static void alan_present_scanner_on_main(void *ctx, AlanQrScanCallback cb) {
    UIViewController *top = alan_find_top_view_controller();
    if (top == nil) {
        cb(ctx, ALAN_QR_STATUS_ERROR, "Unable to locate active iOS window for camera scanner.");
        return;
    }
    // Never attempt to present while another modal is still presenting or dismissing,
    // which UIKit would silently drop and stall the Rust caller.
    if (top.presentedViewController != nil) {
        cb(ctx,
           ALAN_QR_STATUS_ERROR,
           "Another modal transition is in progress. Try scanning the QR code again.");
        return;
    }

    // Validate camera hardware, input, session, and QR metadata support BEFORE presenting VC.
    AVCaptureDevice *device = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
    if (device == nil) {
        cb(ctx,
           ALAN_QR_STATUS_ERROR,
           "Camera is unavailable on this device. Enter a pairing token manually.");
        return;
    }
    NSError *inputError = nil;
    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&inputError];
    if (input == nil) {
        NSString *msg = inputError.localizedDescription ?: @"Unable to open device camera.";
        cb(ctx, ALAN_QR_STATUS_ERROR, [msg UTF8String]);
        return;
    }
    AVCaptureSession *session = [[AVCaptureSession alloc] init];
    if (![session canAddInput:input]) {
        cb(ctx, ALAN_QR_STATUS_ERROR, "Camera input could not be attached.");
        return;
    }
    [session addInput:input];

    AVCaptureMetadataOutput *output = [[AVCaptureMetadataOutput alloc] init];
    if (![session canAddOutput:output]) {
        cb(ctx, ALAN_QR_STATUS_ERROR, "QR metadata scanner is unavailable.");
        return;
    }
    [session addOutput:output];
    if (![output.availableMetadataObjectTypes containsObject:AVMetadataObjectTypeQRCode]) {
        cb(ctx, ALAN_QR_STATUS_ERROR, "QR code recognition is not supported on this device.");
        return;
    }
    output.metadataObjectTypes = @[ AVMetadataObjectTypeQRCode ];

    AlanQrScannerViewController *vc = [[AlanQrScannerViewController alloc] initWithContext:ctx
                                                                                  callback:cb
                                                                            captureSession:session
                                                                            metadataOutput:output];
    [top presentViewController:vc animated:YES completion:nil];
}

void alan_ios_present_qr_scanner(void *ctx, AlanQrScanCallback cb) {
    if (cb == NULL) {
        return;
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        AVAuthorizationStatus auth = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
        if (auth == AVAuthorizationStatusAuthorized) {
            alan_present_scanner_on_main(ctx, cb);
        } else if (auth == AVAuthorizationStatusNotDetermined) {
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo
                                     completionHandler:^(BOOL granted) {
                                         dispatch_async(dispatch_get_main_queue(), ^{
                                             if (granted) {
                                                 alan_present_scanner_on_main(ctx, cb);
                                             } else {
                                                 cb(ctx,
                                                    ALAN_QR_STATUS_ERROR,
                                                    "Camera access was denied. Enable Camera for Alan in iOS Settings.");
                                             }
                                         });
                                     }];
        } else {
            cb(ctx,
               ALAN_QR_STATUS_ERROR,
               "Camera access is disabled. Enable Camera for Alan in iOS Settings.");
        }
    });
}
