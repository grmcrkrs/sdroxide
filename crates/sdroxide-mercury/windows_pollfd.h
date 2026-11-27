/* Compat shim for Mercury's vendored C on MinGW-w64 cross-builds.
 *
 * winsock2.h only exposes WSAPoll's `struct pollfd` and the POLL* event bits
 * when `_WIN32_WINNT >= 0x0600`. The cross toolchain's default SDK version is
 * below that, so the type and constants are missing and Mercury's
 * common/os_interop.h (hermes_poll) and data_interfaces/tcp_interfaces.c fail
 * to compile. MSYS2 sets a recent SDK and gets them from winsock2.h instead,
 * so this shim steps aside there. Force-included by build.rs for the
 * windows-gnu target only; Linux builds use the real <poll.h>.
 */
#pragma once

#if defined(_WIN32)
#include <winsock2.h>
#endif

#if defined(_WIN32) && (!defined(_WIN32_WINNT) || (_WIN32_WINNT < 0x0600))

#define POLLRDNORM 0x0100
#define POLLRDBAND 0x0200
#define POLLIN     (POLLRDNORM | POLLRDBAND)
#define POLLPRI    0x0400
#define POLLWRNORM 0x0010
#define POLLOUT    POLLWRNORM
#define POLLWRBAND 0x0020
#define POLLERR    0x0001
#define POLLHUP    0x0002
#define POLLNVAL   0x0004

struct pollfd {
    SOCKET fd;
    short events;
    short revents;
};

#endif /* _WIN32 && _WIN32_WINNT < 0x0600 */
