//go:build !unix

package bridge

func isPIDAlive(pid int) bool {
	return pid > 0
}
