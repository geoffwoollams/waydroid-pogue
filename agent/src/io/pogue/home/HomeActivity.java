package io.pogue.home;

import android.app.Activity;
import android.os.Bundle;
import android.os.SystemClock;

import java.io.FileOutputStream;

/**
 * An empty, black home activity. Nothing is ever shown to the player.
 *
 * It notes in /data/pogue/home each time it goes behind something ("P <uptime ms>", a game
 * came to the front) and comes back ("R <uptime ms>", the game's last activity ended or it
 * crashed). The host reads this to know when a game is over. Android's uptime clock is the
 * host's CLOCK_MONOTONIC (one kernel), so the host can compare the times with its own.
 */
public class HomeActivity extends Activity {
    private static final String EVENTS = "/data/pogue/home";

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
    }

    @Override
    protected void onResume() {
        super.onResume();
        note('R');
    }

    @Override
    protected void onPause() {
        note('P');
        super.onPause();
    }

    private static void note(char what) {
        try (FileOutputStream out = new FileOutputStream(EVENTS, true)) {
            out.write((what + " " + SystemClock.uptimeMillis() + "\n").getBytes());
        } catch (Exception ignored) {
            // /data/pogue is made by the host; without it nobody is listening.
        }
    }

    @Override
    public void onBackPressed() {
        // Home has nowhere to go back to.
    }
}
