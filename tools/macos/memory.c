// Sample the launched Wine process independently of the frame loop.
// Usage: memory PID > private.csv. Swap and compressor counters are system-wide.
#include <libproc.h>
#include <mach/mach.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/sysctl.h>
#include <time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    const int pid = atoi(argv[1]);
    if (pid <= 0) return 2;
    const mach_port_t host = mach_host_self();
    struct rusage_info_v4 usage;
    uint64_t started = 0;
    puts("unix_s,footprint,peak,resident,pageins,swap_used,swapins,swapouts,compressor_bytes,decompressions,page_size");
    for (;;) {
        vm_statistics64_data_t vm;
        mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
        struct xsw_usage swap;
        size_t n = sizeof(swap);
        if (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&usage) != 0) {
            if (started) return 0;
            perror("proc_pid_rusage");
            return 1;
        }
        if (started && started != usage.ri_proc_start_abstime) return 0;
        started = usage.ri_proc_start_abstime;
        if (host_statistics64(host, HOST_VM_INFO64, (host_info64_t)&vm, &count) != KERN_SUCCESS ||
            sysctlbyname("vm.swapusage", &swap, &n, NULL, 0) != 0) {
            fputs("Cannot read system VM counters\n", stderr);
            return 1;
        }
        printf("%.3f,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%u\n",
               clock_gettime_nsec_np(CLOCK_REALTIME) / 1e9, usage.ri_phys_footprint,
               usage.ri_lifetime_max_phys_footprint, usage.ri_resident_size, usage.ri_pageins,
               swap.xsu_used, vm.swapins, vm.swapouts, (uint64_t)vm.compressor_page_count * vm_page_size,
               vm.decompressions, (unsigned)vm_page_size);
        if (fflush(stdout)) return 1;
        sleep(1);
    }
}
