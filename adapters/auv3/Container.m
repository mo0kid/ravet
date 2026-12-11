// Minimal container app for the AUv3 extension. Launching it once registers
// the embedded extension with the system (as does `pluginkit -a`); it shows
// no window and exits.
#import <Foundation/Foundation.h>

int main(void) {
    @autoreleasepool {
        NSBundle *bundle = NSBundle.mainBundle;
        NSURL *plugins = bundle.builtInPlugInsURL;
        NSArray *items = [NSFileManager.defaultManager contentsOfDirectoryAtURL:plugins
            includingPropertiesForKeys:nil options:0 error:nil];
        for (NSURL *item in items) printf("%s\n", item.lastPathComponent.UTF8String);
    }
    return 0;
}
