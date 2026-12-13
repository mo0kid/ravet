package ravet.standalone;

import android.media.midi.MidiReceiver;
import android.media.midi.MidiUmpDeviceService;
import java.io.IOException;
import java.util.Collections;
import java.util.List;

/**
 * Test only (scripts/build-android.py --test-midi; Android 15, API 35, and
 * later): a virtual UMP device whose output port sends what
 * TestMidiInjector gives it, as big-endian UMP words.
 */
public final class TestUmpService extends MidiUmpDeviceService {
    private static volatile TestUmpService instance;

    @Override
    public void onCreate() {
        super.onCreate();
        instance = this;
    }

    @Override
    public void onDestroy() {
        instance = null;
        super.onDestroy();
    }

    @Override
    public List<MidiReceiver> onGetInputPortReceivers() {
        // UMP devices have as many input as output ports; input is discarded.
        return Collections.singletonList(new MidiReceiver() {
            @Override
            public void onSend(byte[] data, int offset, int count, long timestamp) {}
        });
    }

    /** Sends whole UMP packets from the output port; false when not running. */
    static boolean send(byte[] data) throws IOException {
        TestUmpService service = instance;
        if (service == null || service.getOutputPortReceivers().isEmpty()) {
            return false;
        }
        service.getOutputPortReceivers().get(0).send(data, 0, data.length, System.nanoTime());
        return true;
    }
}
