/* The installed application is immutable. The managed sidecar creates a fresh
 * policy outside the application and profile. Only native bootstrap and the
 * helper fronts read it. No policy language is accepted here. */
#ifndef COLOSSUS_MAC_FUNCTIONAL_SESSION_H_
#define COLOSSUS_MAC_FUNCTIONAL_SESSION_H_

#include <sys/file.h>

static int session_root(char root[PATH_MAX]) {
  const char* temp = getenv("MAC_CHROMIUM_TMPDIR");
  const char suffix[] = "/profile/tmp";
  const char prefix[] = "/private/tmp/cb.";
  if (!temp || strncmp(temp, prefix, sizeof(prefix)-1)) return 0;
  size_t length = strnlen(temp, PATH_MAX);
  const size_t n = sizeof(prefix)-1 + 17;
  if (length != n + sizeof(suffix)-1 || strcmp(temp+n, suffix) ||
      strspn(temp+sizeof(prefix)-1, "0123456789abcdef") != 10 || temp[26] != '/' ||
      strspn(temp+27, "0123456789abcdef") != 6) return 0;
  memcpy(root, temp, n);
  root[n] = '\0';
  struct stat metadata;
  return lstat(root, &metadata) == 0 && S_ISDIR(metadata.st_mode) &&
      metadata.st_uid == geteuid() && (metadata.st_mode & 07777) == 0700;
}

/* Lock before consulting the policy. The supervisor takes an exclusive lock
 * and unlinks the policy before retiring a session. A late entrant cannot
 * race a successful retirement. Keep this read-only fd across the one exec. */
static int hold_session(int fd, const char* path) {
  struct stat held, named;
  return flock(fd, LOCK_SH | LOCK_NB) == 0 && fstat(fd, &held) == 0 &&
      lstat(path, &named) == 0 && held.st_ino == named.st_ino &&
      held.st_dev == named.st_dev && fcntl(fd, F_SETFD, 0) == 0;
}

extern int sandbox_check(pid_t, const char*, int, ...);
static int isolated_profile(void) {
  static const char* const services[] = {
    "com.apple.securityd", "com.apple.securityd.xpc", "com.apple.secd",
    "com.apple.security.agent", "com.apple.SecurityAgent",
  };
  for (size_t i = 0; i < sizeof(services)/sizeof(services[0]); i++)
    if (sandbox_check(getpid(), "mach-lookup", 2, services[i]) != 1) return 0;
  return 1;
}

#endif
