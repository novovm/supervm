import org.novovm.wallet.AssetDisplay;
import org.novovm.wallet.AssetDisplay.Read;
import static org.novovm.wallet.AssetDisplay.State.*;

public final class AssetDisplayTest {
    private static final AssetDisplay display = new AssetDisplay();

    private static void expect(AssetDisplay.State state, String amount) {
        if (display.state() != state || !java.util.Objects.equals(amount, display.visibleAtoms()))
            throw new AssertionError(state);
    }

    public static void main(String[] args) {
        display.confirmedEmpty(null);
        expect(LOCKED, null);
        Read first = display.beginRead();
        display.partial(first, "0");
        expect(SYNCING, null);
        display.partial(first, "49000000000");
        expect(SYNCING, "49000000000");
        display.complete(first, "50000000000");
        expect(BALANCE, "50000000000");
        Read stale = display.beginRead();
        expect(SYNCING, null);
        Read current = display.beginRead();
        display.complete(stale, "123");
        display.failed(stale);
        expect(SYNCING, null);
        display.partial(current, "3");
        display.lock();
        display.complete(current, "3");
        expect(LOCKED, null);
        current = display.beginRead();
        display.partial(current, "2");
        display.failed(current);
        display.confirmedEmpty(current);
        expect(UNAVAILABLE, null);
        current = display.beginRead();
        display.partial(current, "4");
        display.confirmedEmpty(current);
        expect(UNAVAILABLE, null);
        current = display.beginRead();
        display.partial(current, "4");
        display.partial(current, "0");
        display.confirmedEmpty(current);
        expect(UNAVAILABLE, null);
        current = display.beginRead();
        display.partial(current, "4");
        display.complete(current, "3");
        expect(UNAVAILABLE, null);
        for (String bad : new String[]{null, "", "0", "-1", "1.2", "01", "340282366920938463463374607431768211456"}) {
            current = display.beginRead();
            display.partial(current, "1");
            display.complete(current, bad);
            expect(UNAVAILABLE, null);
        }
        current = display.beginRead();
        display.confirmedEmpty(current);
        display.partial(current, "10");
        expect(EMPTY, "0");
        display.lock();
        expect(LOCKED, null);
        System.out.println("AssetDisplayTest passed");
    }
}
