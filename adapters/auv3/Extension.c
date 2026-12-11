// App extension executable. The principal class and the product live in the
// adapter and product dylibs under Contents/Frameworks; NSExtensionMain (the
// entry point, set by the linker) loads the principal class named in Info.plist.
// Referencing the adapter keeps the linker from dropping it.
typedef struct objc_class *Class;
extern Class ravet_auv3_unit_class(void);
__attribute__((used)) static Class (*const keep)(void) = ravet_auv3_unit_class;
