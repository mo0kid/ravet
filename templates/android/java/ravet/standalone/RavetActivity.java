package ravet.standalone;

import android.app.Activity;
import android.content.Context;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.media.AudioManager;
import android.media.midi.MidiDevice;
import android.media.midi.MidiDeviceInfo;
import android.media.midi.MidiManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.ViewGroup;
import android.webkit.JavascriptInterface;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.ByteArrayInputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * The Java shell of a RAVET Android standalone application (decision 0316):
 * loads the product's native library, shows its editor in a WebView, starts
 * audio while the activity is visible, and connects every MIDI device output
 * port to the runner (byte-stream devices, and UMP devices on Android 13+).
 * The library name comes from the {@code ravet.library} meta-data.
 */
public final class RavetActivity extends Activity {
    static final String TAG = "RAVET";
    private static final String HOST = "editor.ravet.invalid";
    private static final String ORIGIN = "https://" + HOST + "/";
    /** Lets the page's editor client post messages through the bridge. */
    private static final String SHIM = "<script>window.webkit=window.webkit||{};"
            + "window.webkit.messageHandlers=window.webkit.messageHandlers||{};"
            + "window.webkit.messageHandlers.ravet={postMessage:function(m){"
            + "ravetAndroid.post(typeof m==='string'?m:JSON.stringify(m));}};</script>";

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Map<Integer, OpenDevice> devices = new HashMap<>();
    private final Set<Integer> opening = new HashSet<>();
    private WebView web;
    private TextView statusView;
    private MidiManager midi;
    private MidiManager.DeviceCallback callback;
    private boolean created;
    private boolean started;

    private static final class OpenDevice {
        final MidiDevice device;
        final List<Integer> keys = new ArrayList<>();
        OpenDevice(MidiDevice device) {
            this.device = device;
        }
    }

    private final Runnable poll = new Runnable() {
        @Override
        public void run() {
            for (int i = 0; i < 16; i++) {
                String message = RavetNative.snapshot();
                if (message == null) {
                    break;
                }
                web.evaluateJavascript(
                        "window.ravetUpdate&&window.ravetUpdate(" + message + ")", null);
            }
            main.postDelayed(this, 16);
        }
    };

    private final Runnable report = new Runnable() {
        @Override
        public void run() {
            String status = RavetNative.status();
            if (status != null) {
                statusView.setText(status);
                Log.i(TAG, status);
            }
            main.postDelayed(this, 2000);
        }
    };

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        statusView = new TextView(this);
        statusView.setTextSize(11);
        statusView.setPadding(16, 8, 16, 8);
        String library = null;
        try {
            ActivityInfo info = getPackageManager().getActivityInfo(
                    getComponentName(), PackageManager.GET_META_DATA);
            if (info.metaData != null) {
                library = info.metaData.getString("ravet.library");
            }
        } catch (PackageManager.NameNotFoundException ignored) {
            // Handled below.
        }
        try {
            if (library == null) {
                throw new UnsatisfiedLinkError("no ravet.library meta-data");
            }
            System.loadLibrary(library);
            created = RavetNative.create(getApplicationContext(),
                    getFilesDir().getAbsolutePath());
        } catch (UnsatisfiedLinkError error) {
            Log.e(TAG, "could not load the product library", error);
        }
        if (!created) {
            statusView.setText("The product could not be loaded.");
            setContentView(statusView);
            return;
        }
        web = new WebView(this);
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        web.addJavascriptInterface(new Bridge(), "ravetAndroid");
        web.setWebViewClient(new EditorClient());
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.addView(statusView, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        layout.addView(web, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        if (Build.VERSION.SDK_INT >= 30) {
            // Android 15 draws apps edge to edge; keep content off the bars.
            layout.setOnApplyWindowInsetsListener(new android.view.View.OnApplyWindowInsetsListener() {
                @Override
                public android.view.WindowInsets onApplyWindowInsets(android.view.View view,
                        android.view.WindowInsets insets) {
                    android.graphics.Insets bars = insets.getInsets(
                            android.view.WindowInsets.Type.systemBars());
                    view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                    return insets;
                }
            });
        }
        setContentView(layout);
        web.loadUrl(ORIGIN + "index.html");
        if (getPackageManager().hasSystemFeature(PackageManager.FEATURE_MIDI)) {
            midi = (MidiManager) getSystemService(Context.MIDI_SERVICE);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        if (!created) {
            return;
        }
        AudioManager audio = (AudioManager) getSystemService(Context.AUDIO_SERVICE);
        int rate = 48000;
        try {
            String property = audio.getProperty(AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE);
            if (property != null) {
                rate = Integer.parseInt(property);
            }
        } catch (NumberFormatException ignored) {
            // Keep 48 kHz.
        }
        String error = RavetNative.start(rate, 0);
        if (error != null) {
            Log.e(TAG, "audio did not start: " + error);
        }
        started = true;
        openMidi();
        main.post(poll);
        main.post(report);
    }

    @Override
    protected void onStop() {
        if (created) {
            main.removeCallbacks(poll);
            main.removeCallbacks(report);
            started = false;
            closeMidi();
            RavetNative.stop();
            String error = RavetNative.save();
            if (error != null) {
                Log.e(TAG, "state not saved: " + error);
            }
        }
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        if (created) {
            RavetNative.destroy();
            web.destroy();
        }
        super.onDestroy();
    }

    // ---- MIDI ------------------------------------------------------------

    private void openMidi() {
        if (midi == null) {
            return;
        }
        List<MidiDeviceInfo> infos = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 33) {
            infos.addAll(midi.getDevicesForTransport(MidiManager.TRANSPORT_MIDI_BYTE_STREAM));
            infos.addAll(midi.getDevicesForTransport(
                    MidiManager.TRANSPORT_UNIVERSAL_MIDI_PACKETS));
        } else {
            for (MidiDeviceInfo info : midi.getDevices()) {
                infos.add(info);
            }
        }
        if (callback == null) {
            callback = new MidiManager.DeviceCallback() {
                @Override
                public void onDeviceAdded(MidiDeviceInfo info) {
                    if (started) {
                        openDevice(info);
                    }
                }

                @Override
                public void onDeviceRemoved(MidiDeviceInfo info) {
                    closeDevice(info.getId());
                }
            };
            if (Build.VERSION.SDK_INT >= 33) {
                midi.registerDeviceCallback(MidiManager.TRANSPORT_MIDI_BYTE_STREAM,
                        getMainExecutor(), callback);
                midi.registerDeviceCallback(MidiManager.TRANSPORT_UNIVERSAL_MIDI_PACKETS,
                        getMainExecutor(), callback);
            } else {
                midi.registerDeviceCallback(callback, main);
            }
        }
        for (MidiDeviceInfo info : infos) {
            openDevice(info);
        }
    }

    private static String name(MidiDeviceInfo info) {
        Bundle properties = info.getProperties();
        String name = properties.getString(MidiDeviceInfo.PROPERTY_NAME);
        if (name == null) {
            name = properties.getString(MidiDeviceInfo.PROPERTY_PRODUCT);
        }
        return name != null ? name : "MIDI device " + info.getId();
    }

    private void openDevice(final MidiDeviceInfo info) {
        final int id = info.getId();
        if (info.getOutputPortCount() == 0 || devices.containsKey(id) || opening.contains(id)) {
            return;
        }
        opening.add(id);
        midi.openDevice(info, new MidiManager.OnDeviceOpenedListener() {
            @Override
            public void onDeviceOpened(MidiDevice device) {
                opening.remove(id);
                if (device == null) {
                    Log.w(TAG, "could not open MIDI device " + name(info));
                    return;
                }
                if (!started) {
                    close(device);
                    return;
                }
                int protocol = Build.VERSION.SDK_INT >= 33 ? info.getDefaultProtocol() : -1;
                OpenDevice open = new OpenDevice(device);
                for (int port = 0; port < info.getOutputPortCount(); port++) {
                    String label = name(info) + (info.getOutputPortCount() > 1
                            ? " " + (port + 1) : "");
                    int key = RavetNative.addMidi(device, port, protocol, label);
                    if (key >= 0) {
                        open.keys.add(key);
                        Log.i(TAG, "MIDI input " + label + (protocol >= 0
                                ? " (UMP, protocol " + protocol + ")" : " (byte stream)"));
                    } else {
                        Log.w(TAG, "MIDI input " + label + " was not connected");
                    }
                }
                if (open.keys.isEmpty()) {
                    close(device);
                } else {
                    devices.put(id, open);
                }
            }
        }, main);
    }

    private void closeDevice(int id) {
        OpenDevice open = devices.remove(id);
        if (open == null) {
            return;
        }
        // Native inputs first: AMidi must be released before the Java device.
        for (int key : open.keys) {
            RavetNative.removeMidi(key);
        }
        close(open.device);
    }

    private void closeMidi() {
        for (Integer id : new ArrayList<>(devices.keySet())) {
            closeDevice(id);
        }
    }

    private static void close(MidiDevice device) {
        try {
            device.close();
        } catch (java.io.IOException error) {
            Log.w(TAG, "closing a MIDI device failed", error);
        }
    }

    // ---- Editor ----------------------------------------------------------

    private final class Bridge {
        /** Called by the page on the WebView's bridge thread. */
        @JavascriptInterface
        public void post(final String json) {
            main.post(new Runnable() {
                @Override
                public void run() {
                    if (created) {
                        RavetNative.message(json);
                    }
                }
            });
        }
    }

    private static WebResourceResponse response(String mime, byte[] data) {
        if (data == null) {
            return new WebResourceResponse("text/plain", "utf-8", 404, "Not Found", null,
                    new ByteArrayInputStream(new byte[0]));
        }
        return new WebResourceResponse(mime, null, new ByteArrayInputStream(data));
    }

    /** Serves the page and its assets from memory; nothing else loads. */
    private final class EditorClient extends WebViewClient {
        @Override
        public WebResourceResponse shouldInterceptRequest(WebView view,
                WebResourceRequest request) {
            Uri url = request.getUrl();
            if (!"https".equals(url.getScheme()) || !HOST.equals(url.getHost())
                    || !"GET".equals(request.getMethod())) {
                return response(null, null);
            }
            String path = url.getPath() == null ? "" : url.getPath();
            if (path.startsWith("/")) {
                path = path.substring(1);
            }
            // Native calls belong to the main thread; this runs on a WebView
            // thread, so fetch on the main thread and wait.
            final String asset = path;
            final Object[] result = new Object[2];
            final java.util.concurrent.CountDownLatch done =
                    new java.util.concurrent.CountDownLatch(1);
            main.post(new Runnable() {
                @Override
                public void run() {
                    if (asset.isEmpty() || asset.equals("index.html")) {
                        String page = RavetNative.page();
                        if (page != null) {
                            result[0] = "text/html";
                            result[1] = injectShim(page).getBytes(StandardCharsets.UTF_8);
                        }
                    } else {
                        result[0] = RavetNative.assetMime(asset);
                        result[1] = RavetNative.asset(asset);
                    }
                    done.countDown();
                }
            });
            try {
                done.await();
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                return response(null, null);
            }
            return response((String) result[0], (byte[]) result[1]);
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
            return true;
        }
    }

    /** The bridge shim at the start of {@code <head>}, before the editor client. */
    static String injectShim(String page) {
        String lower = page.toLowerCase(java.util.Locale.ROOT);
        int head = lower.indexOf("<head");
        int end = head < 0 ? -1 : lower.indexOf('>', head);
        if (end < 0) {
            return SHIM + page;
        }
        return page.substring(0, end + 1) + SHIM + page.substring(end + 1);
    }
}
