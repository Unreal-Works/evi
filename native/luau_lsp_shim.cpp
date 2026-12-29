#include <cstddef>
#include <cstdio>
#include <iostream>
#include <mutex>
#include <string>

#if !defined(_WIN32)
#include <cerrno>
#include <fcntl.h>
#include <thread>
#include <unistd.h>
#else
#include <clocale>
#include <vector>
#endif

int evi_luau_lsp_cxx_main(int argc, char** argv);

extern "C" void evi_luau_lsp_log(const char* data, std::size_t len);
extern "C" void evi_luau_lsp_log_flush();

namespace
{

std::mutex g_orig_stderr_mutex;
int g_orig_stderr_fd = -1;

#if !defined(_WIN32)

void writeAll(int fd, const char* data, std::size_t len)
{
    std::size_t written = 0;
    while (written < len)
    {
        ssize_t n = ::write(fd, data + written, len - written);
        if (n > 0)
        {
            written += static_cast<std::size_t>(n);
        }
        else if (n < 0 && errno == EINTR)
        {
            continue;
        }
        else
        {
            break;
        }
    }
}

void setCloexec(int fd)
{
    int flags = ::fcntl(fd, F_GETFD);
    if (flags >= 0)
        ::fcntl(fd, F_SETFD, flags | FD_CLOEXEC);
}

// Redirect fd 2 to a pipe so both C fprintf(stderr, ...) and C++ std::cerr flow
// through Rust's tracing subscriber in a single ordered stream.
class StderrPipeGuard
{
public:
    StderrPipeGuard()
    {
        std::cerr.flush();
        std::fflush(stderr);

        int fds[2];
        if (::pipe(fds) != 0)
            return;

        setCloexec(fds[0]);
        setCloexec(fds[1]);

        int origFd = ::dup(STDERR_FILENO);
        if (origFd < 0)
        {
            ::close(fds[0]);
            ::close(fds[1]);
            return;
        }
        setCloexec(origFd);

        {
            std::lock_guard<std::mutex> lock(g_orig_stderr_mutex);
            if (g_orig_stderr_fd >= 0)
            {
                ::close(origFd);
                ::close(fds[0]);
                ::close(fds[1]);
                return;
            }
            g_orig_stderr_fd = origFd;
        }

        if (::dup2(fds[1], STDERR_FILENO) < 0)
        {
            std::lock_guard<std::mutex> lock(g_orig_stderr_mutex);
            g_orig_stderr_fd = -1;
            ::close(origFd);
            ::close(fds[0]);
            ::close(fds[1]);
            return;
        }
        ::close(fds[1]);

        readFd_ = fds[0];
        active_ = true;
        reader_ = std::thread([this]() { readLoop(); });
    }

    ~StderrPipeGuard()
    {
        if (!active_)
            return;

        std::cerr.flush();
        std::fflush(stderr);

        int origFd = -1;
        {
            std::lock_guard<std::mutex> lock(g_orig_stderr_mutex);
            origFd = g_orig_stderr_fd;
        }

        // Restoring fd 2 drops the last write reference so readLoop sees EOF.
        if (origFd >= 0)
            ::dup2(origFd, STDERR_FILENO);

        if (reader_.joinable())
            reader_.join();

        if (readFd_ >= 0)
            ::close(readFd_);

        std::lock_guard<std::mutex> lock(g_orig_stderr_mutex);
        if (g_orig_stderr_fd == origFd)
            g_orig_stderr_fd = -1;
        if (origFd >= 0)
            ::close(origFd);
    }

private:
    void readLoop()
    {
        char chunk[4096];
        std::string line;

        for (;;)
        {
            ssize_t n = ::read(readFd_, chunk, sizeof(chunk));
            if (n > 0)
            {
                for (ssize_t i = 0; i < n; ++i)
                {
                    if (chunk[i] == '\n')
                    {
                        if (!line.empty())
                        {
                            evi_luau_lsp_log(line.data(), line.size());
                            line.clear();
                        }
                    }
                    else
                    {
                        line.push_back(chunk[i]);
                    }
                }
            }
            else if (n < 0 && errno == EINTR)
            {
                continue;
            }
            else
            {
                break;
            }
        }

        if (!line.empty())
            evi_luau_lsp_log(line.data(), line.size());
        evi_luau_lsp_log_flush();
    }

    bool active_ = false;
    int readFd_ = -1;
    std::thread reader_;
};

#else

// Fallback for Windows: buffer std::cerr line by line and forward to Rust's tracing subscriber.
// sync() is intentionally a no-op because std::cerr has unitbuf enabled, which would
// otherwise flush every individual << chunk as its own log line.
class TracingCerrBuf : public std::streambuf
{
public:
    void flush()
    {
        std::lock_guard<std::mutex> lock(mutex_);
        flushLocked();
    }

protected:
    int_type overflow(int_type ch) override
    {
        if (traits_type::eq_int_type(ch, traits_type::eof()))
            return traits_type::not_eof(ch);

        char c = traits_type::to_char_type(ch);
        std::lock_guard<std::mutex> lock(mutex_);
        if (c == '\n')
            flushLocked();
        else
            buffer_.push_back(c);

        return ch;
    }

    std::streamsize xsputn(const char* s, std::streamsize count) override
    {
        std::lock_guard<std::mutex> lock(mutex_);
        for (std::streamsize i = 0; i < count; ++i)
        {
            if (s[i] == '\n')
                flushLocked();
            else
                buffer_.push_back(s[i]);
        }
        return count;
    }

    int sync() override
    {
        return 0;
    }

private:
    void flushLocked()
    {
        if (!buffer_.empty())
        {
            evi_luau_lsp_log(buffer_.data(), buffer_.size());
            buffer_.clear();
        }
    }

    std::mutex mutex_;
    std::string buffer_;
};

struct CerrRedirectGuard
{
    TracingCerrBuf buf;
    std::streambuf* prev;

    CerrRedirectGuard()
        : prev(std::cerr.rdbuf(&buf))
    {
    }

    ~CerrRedirectGuard()
    {
        buf.flush();
        evi_luau_lsp_log_flush();
        std::cerr.rdbuf(prev);
    }
};

#endif

#if defined(_WIN32)
std::vector<std::string> g_args;
#endif

} // namespace

#if defined(_WIN32)
// main.cpp calls this instead of getUtf8CommandLineArgs, which returns evi's own arguments.
namespace Luau::FileUtils
{
std::vector<std::string> evi_luau_lsp_args()
{
    return g_args;
}
} // namespace Luau::FileUtils
#endif

// Write directly to the pre-redirect stderr fd so tracing output never loops back into the pipe.
extern "C" void evi_luau_lsp_write_stderr(const char* data, std::size_t len)
{
    if (!data || len == 0)
        return;

#if !defined(_WIN32)
    std::lock_guard<std::mutex> lock(g_orig_stderr_mutex);
    int fd = g_orig_stderr_fd >= 0 ? g_orig_stderr_fd : STDERR_FILENO;
    writeAll(fd, data, len);
#else
    std::fwrite(data, 1, len, stderr);
    std::fflush(stderr);
#endif
}

extern "C" int evi_luau_lsp_run(int argc, char** argv)
{
#if !defined(_WIN32)
    StderrPipeGuard guard;
#else
    CerrRedirectGuard guard;
    g_args.assign(argv, argv + argc);
    // luau-lsp takes the working directory for UTF-8, which it otherwise isn't.
    std::setlocale(LC_CTYPE, ".UTF8");
#endif
    return evi_luau_lsp_cxx_main(argc, argv);
}
