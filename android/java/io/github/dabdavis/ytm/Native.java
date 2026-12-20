package io.github.dabdavis.ytm;

/** The Rust side (android/src/lib.rs), loaded by MainActivity. */
final class Native {
    private Native() {}

    /** 0 toggle, 1 next, 2 previous, 3 play, 4 pause. */
    static native void command(int cmd);

    static native void seek(long ms);

    /** "title\tartist\tplaying(0/1)\tposition ms\tduration ms\tart URL", or "". */
    static native String state();

    static native void search(String query);

    /** The web view's cookies for music.youtube.com, once signed in. */
    static native void signedIn(String cookies);

    /** The text of a cookies.txt the user picked. */
    static native void cookiesFile(String text);

    /** The system bars' heights, in dp. */
    static native void insets(float top, float bottom);

    static native void installStatus(String message);
}
