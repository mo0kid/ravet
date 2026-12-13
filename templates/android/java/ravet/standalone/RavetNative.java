package ravet.standalone;

/**
 * Native methods of a RAVET product's Android library, exported by
 * {@code ravet_plugin::export_android!}. Call them on the main thread only;
 * the runner lives in the main thread's storage (see decision 0316).
 */
final class RavetNative {
    private RavetNative() {}

    /**
     * Creates the runner; state is kept in {@code filesDir/state.ravet}.
     * {@code context} is the application context (registered for AAudio).
     */
    static native boolean create(Object context, String filesDir);

    /** The editor page (served as index.html), or null. */
    static native String page();

    /** An editor asset by relative path, or null. */
    static native byte[] asset(String path);

    /** An editor asset's content type, or null. */
    static native String assetMime(String path);

    /** A message from the editor page (editor protocol JSON). */
    static native void message(String json);

    /** The next message for the editor page, or null. */
    static native String snapshot();

    /** Starts audio on the default output; null on success, else the error. */
    static native String start(int sampleRate, int frames);

    /** Stops audio and closes every native MIDI input. */
    static native void stop();

    /**
     * Reads output port {@code port} of an open MidiDevice whose default
     * protocol is {@code protocol} (-1 for byte-stream devices). Returns the
     * input's key, or -1. Keep the device open until removeMidi or stop.
     */
    static native int addMidi(Object device, int port, int protocol, String name);

    /** Closes a native MIDI input. */
    static native void removeMidi(int key);

    /** One status line, or null. */
    static native String status();

    /** Saves the state; null on success, else the error. */
    static native String save();

    /** Stops, saves and drops the runner. */
    static native void destroy();
}
