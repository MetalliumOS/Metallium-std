#ifndef _MCC_ARPA_INET_H
#define _MCC_ARPA_INET_H
#include_next <arpa/inet.h>
#include <netinet/in.h>
#ifdef __cplusplus
extern "C" {
#endif
int inet_pton(int, const char *, void *);
const char *inet_ntop(int, const void *, char *, socklen_t);
in_addr_t inet_addr(const char *);
int inet_aton(const char *, struct in_addr *);
char *inet_ntoa(struct in_addr);
#ifdef __cplusplus
}
#endif
#endif
