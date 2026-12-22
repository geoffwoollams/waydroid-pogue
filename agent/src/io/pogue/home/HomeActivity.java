package io.pogue.home;

import android.app.Activity;
import android.os.Bundle;

/** An empty, black home activity. Nothing is ever shown to the player. */
public class HomeActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
    }

    @Override
    public void onBackPressed() {
        // Home has nowhere to go back to.
    }
}
