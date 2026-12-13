package ravet.standalone;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.util.Log;

/**
 * Test only: {@code adb shell am broadcast -n <package>/ravet.standalone.TestMidiInjector
 * --es bytes "90 3c 64" [--ez ump true]} sends the hexadecimal bytes through
 * TestMidiService (or TestUmpService), which the running activity has opened
 * like any other MIDI device.
 */
public final class TestMidiInjector extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        String text = intent.getStringExtra("bytes");
        boolean ump = intent.getBooleanExtra("ump", false);
        if (text == null) {
            return;
        }
        String[] parts = text.trim().split("[\\s,]+");
        byte[] data = new byte[parts.length];
        try {
            for (int i = 0; i < parts.length; i++) {
                data[i] = (byte) Integer.parseInt(parts[i], 16);
            }
            boolean sent;
            if (ump && Build.VERSION.SDK_INT >= 35) {
                sent = TestUmpService.send(data);
            } else {
                sent = !ump && TestMidiService.send(data);
            }
            Log.i(RavetActivity.TAG, "test MIDI " + (ump ? "UMP " : "") + text
                    + (sent ? " sent" : " not sent (device not open)"));
        } catch (NumberFormatException | java.io.IOException error) {
            Log.w(RavetActivity.TAG, "test MIDI failed", error);
        }
    }
}
