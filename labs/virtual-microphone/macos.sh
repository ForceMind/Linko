set -euo pipefail
src="$(cd "$(dirname "$0")" && pwd)"
cd "$RUNNER_TEMP"
bundle=LinkoMic.driver/Contents
mkdir -p "$bundle/MacOS"
clang -std=c11 -Wall -Werror "$src/pcm_test.c" -o pcm_test
./pcm_test
clang -std=c11 -Wall -Werror "$src/pipe_host.c" -framework CoreFoundation -framework CoreAudio -o linko-mic-output
clang -std=c11 -Wall -Werror -DLINKO_SYNTHETIC_CHECK "$src/pipe_host.c" -framework CoreFoundation -framework CoreAudio -o linko-mic-host
clang -std=c11 -Wall -Werror -bundle "$src/macos.c" -framework CoreFoundation -framework CoreAudio -o "$bundle/MacOS/LinkoMic"
clang -std=c11 -Wall -Werror "$src/mac_test.c" -framework CoreFoundation -framework CoreAudio -o mac_test
type="$(./mac_test "$bundle/MacOS/LinkoMic")"
factory='E319D0EB-69A4-45D9-B87F-E5DC36C0CE80'
cat > "$bundle/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>LinkoMic</string>
<key>CFBundleIdentifier</key><string>org.linko.mic</string>
<key>CFBundleName</key><string>Linko Microphone</string>
<key>CFBundlePackageType</key><string>BNDL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>${LINKO_VERSION%-*}</string>
<key>LinkoVersion</key><string>$LINKO_VERSION</string>
<key>CFPlugInFactories</key><dict><key>$factory</key><string>LinkoCreate</string></dict>
<key>CFPlugInTypes</key><dict><key>$type</key><array><string>$factory</string></array></dict>
</dict></plist>
EOF
plutil -lint "$bundle/Info.plist"
echo 'HAL factory, input-only device, rate, stream, silence and stop passed'
