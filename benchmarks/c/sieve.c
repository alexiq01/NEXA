#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(void){ long n=100000; char*f=malloc(n); memset(f,1,n);
 for(long p=2;p*p<n;p++) if(f[p]) for(long j=p*p;j<n;j+=p) f[j]=0;
 long c=0; for(long i=2;i<n;i++) c+=f[i]; printf("%ld\n",c); return 0; }
