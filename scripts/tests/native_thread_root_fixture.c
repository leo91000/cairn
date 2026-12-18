/* Keep one live thread with a filesystem root after the group leader exits. */
#include <pthread.h>
#include <unistd.h>

static pthread_t leader;

static void *worker(void *unused) {
  (void)unused;
  if (pthread_join(leader, NULL) != 0) {
    _exit(2);
  }

  if (write(STDOUT_FILENO, "ready\n", 6) != 6) {
    _exit(3);
  }

  char release;
  _exit(read(STDIN_FILENO, &release, 1) == 1 && release == 'x' ? 0 : 4);
}

int main(void) {
  leader = pthread_self();
  pthread_t thread;
  if (pthread_create(&thread, NULL, worker, NULL) != 0) {
    return 1;
  }
  pthread_exit(NULL);
}
