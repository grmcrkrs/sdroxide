# Single-shot key+tone test. argv[1] = "control" or "stream".
# Keys the radio once for 3 seconds with a 1 kHz tone on the USB audio.
import socket, struct, time, sys, threading
import serial
import numpy as np
import sounddevice as sd

mode = sys.argv[1] if len(sys.argv) > 1 else "control"
RADIO = "192.168.1.199"
DISC_PORT = 50002
LISTEN_PORT = 50099
MAGIC = b"\xaa\x55\x55\xaa"
COM = "COM11"

def pkt(cmd, payload=b""):
    return MAGIC + struct.pack(">H", cmd) + payload

dev = None
for i, d in enumerate(sd.query_devices()):
    if "USB Audio Device" in d["name"] and d["max_output_channels"] > 0:
        dev = i
        break
if dev is None:
    print("no usb audio", flush=True); sys.exit(1)

SR = 48000
tone_on = threading.Event()
def tone_loop():
    t = 0
    with sd.OutputStream(device=dev, samplerate=SR, channels=2, dtype="float32") as st:
        while True:
            tone_on.wait()
            while tone_on.is_set():
                n = 480
                x = 0.4 * np.sin(2 * np.pi * 1000 * (t + np.arange(n)) / SR)
                t += n
                st.write(np.column_stack([x, x]).astype(np.float32))
            time.sleep(0.05)
threading.Thread(target=tone_loop, daemon=True).start()

hb_stop = threading.Event()
if mode == "stream":
    ip = None
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.connect((RADIO, DISC_PORT))
    ip = s.getsockname()[0]
    s.close()
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    udp.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
    udp.bind(("0.0.0.0", LISTEN_PORT))
    udp.settimeout(0.2)
    payload = socket.inet_aton(ip) + struct.pack(">H", LISTEN_PORT)
    disc = pkt(0x0101, payload)
    hb = pkt(0x0102)
    radio = None
    t0 = time.time()
    while radio is None and time.time() - t0 < 10:
        udp.sendto(disc, (RADIO, DISC_PORT))
        try:
            data, src = udp.recvfrom(2048)
            if data[:4] == MAGIC and struct.unpack(">H", data[4:6])[0] == 0x0201:
                radio = (src[0], struct.unpack(">H", data[10:12])[0])
        except socket.timeout:
            pass
    if radio is None:
        print("no radio", flush=True); sys.exit(1)
    iq = [0]
    def hb_loop():
        while not hb_stop.is_set():
            udp.sendto(hb, radio)
            time.sleep(0.5)
    threading.Thread(target=hb_loop, daemon=True).start()
    def eat_loop():
        while True:
            try:
                data, src = udp.recvfrom(2048)
                if len(data) >= 6 and struct.unpack(">H", data[4:6])[0] == 0x0202:
                    iq[0] += 1
            except socket.timeout:
                pass
    udp.settimeout(0.1)
    threading.Thread(target=eat_loop, daemon=True).start()
    time.sleep(3)
    print(f"stream active ({iq[0]} iq frames in 3s)", flush=True)

ser = serial.Serial(COM, 115200, timeout=0.3)
ptt_on  = bytes([0xFE,0xFE,0x70,0xE0,0x1C,0x00,0x01,0xFD])
ptt_off = bytes([0xFE,0xFE,0x70,0xE0,0x1C,0x00,0x00,0xFD])

print("KEYING IN 5 SECONDS - WATCH THE RADIO NOW", flush=True)
time.sleep(5)
tone_on.set()
time.sleep(0.2)
ser.write(ptt_on)
print(f">>> KEYED ({mode}) - 3 seconds of tone <<<", flush=True)
time.sleep(3)
ser.write(ptt_off)
tone_on.clear()
print("unkeyed", flush=True)
time.sleep(0.5)
ser.close()
hb_stop.set()
print("done", flush=True)
