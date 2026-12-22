package io.pogue.gms;

import android.app.Activity;
import android.os.Bundle;

/** Stands in for a Google screen: draws nothing and closes at once, as if the player had cancelled it. */
public class CancelActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setResult(RESULT_CANCELED);
        finish();
    }
}
