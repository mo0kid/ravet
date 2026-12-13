package ravet.standalone;

import android.media.midi.MidiDeviceService;
import android.media.midi.MidiReceiver;
import java.io.IOException;

/**
 * Test only (scripts/build-android.py --test-midi): a virtual byte-stream MIDI
 * device with one output port, so the runner's AMidi path can be exercised
 * without hardware. TestMidiInjector sends bytes through it.
 */
public final class TestMidiService extends MidiDeviceService {
    private static volatile TestMidiService instance;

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
    public MidiReceiver[] onGetInputPortReceivers() {
        return new MidiReceiver[0];
    }

    /** Sends {@code data} from the output port; false when not running. */
    static boolean send(byte[] data) throws IOException {
        TestMidiService service = instance;
        if (service == null || service.getOutputPortReceivers().length == 0) {
            return false;
        }
        service.getOutputPortReceivers()[0].send(data, 0, data.length, System.nanoTime());
        return true;
    }
}
