"""Tiny TCP speed test.  speed.py serve | speed.py up|down HOST SECONDS"""
import socket
import sys
import time

PORT = 9000
CHUNK = b"\0" * 65536
WARMUP = 4.0  # ignore TCP's slow start


def receive(conn, show):
    start = time.monotonic()
    total = counted = 0
    mark, mark_bytes = start, 0
    while data := conn.recv(65536):
        now = time.monotonic()
        total += len(data)
        if now - start >= WARMUP:
            counted += len(data)
        if show and now - mark >= 1:
            print(f"    t={now - start:4.0f}s {(total - mark_bytes) * 8 / (now - mark) / 1e6:6.1f} Mbps", flush=True)
            mark, mark_bytes = now, total
    return counted * 8 / max(time.monotonic() - start - WARMUP, 0.1) / 1e6


def send(conn, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        conn.sendall(CHUNK)
    conn.shutdown(socket.SHUT_WR)


def serve():
    server = socket.create_server(("0.0.0.0", PORT))
    while True:
        conn, _ = server.accept()
        with conn:
            try:
                mode, seconds = conn.recv(16).decode().split()
                if mode == "up":
                    conn.sendall(f"{receive(conn, False):.2f}".encode())
                else:
                    send(conn, float(seconds))
            except (OSError, ValueError) as error:
                print("server:", error, flush=True)


def main():
    if sys.argv[1] == "serve":
        return serve()
    mode, host, seconds = sys.argv[1], sys.argv[2], float(sys.argv[3])
    show = "--show" in sys.argv
    with socket.create_connection((host, PORT), timeout=20) as conn:
        conn.sendall(f"{mode} {seconds}".ljust(16).encode())
        if mode == "up":
            send(conn, seconds)
            print(conn.recv(64).decode())
        else:
            print(f"{receive(conn, show):.2f}")


main()
