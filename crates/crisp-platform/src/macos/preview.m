#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

int crisp_preview_create(const uint8_t *pixels, size_t len) {
    char name[32];
    snprintf(name, sizeof(name), "/crisp-%08x%08x", arc4random(), arc4random());
    int writer = shm_open(name, O_CREAT | O_EXCL | O_RDWR, 0600);
    if (writer < 0) return -1;
    int reader = shm_open(name, O_RDONLY, 0);
    if (shm_unlink(name) == 0 && reader >= 0 && ftruncate(writer, len) == 0) {
        void *view = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_SHARED, writer, 0);
        if (view != MAP_FAILED) {
            memcpy(view, pixels, len);
            munmap(view, len);
            close(writer);
            return reader;
        }
    }
    if (reader >= 0) close(reader);
    close(writer);
    return -1;
}

int crisp_preview_send(int socket, int reader) {
    uint8_t marker = 1;
    struct iovec iov = { &marker, 1 };
    union { struct cmsghdr align; char bytes[CMSG_SPACE(sizeof(int))]; } control = {0};
    struct msghdr msg = {0};
    msg.msg_iov = &iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.bytes;
    msg.msg_controllen = sizeof(control.bytes);
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &reader, sizeof(reader));
    return (int)sendmsg(socket, &msg, 0);
}
