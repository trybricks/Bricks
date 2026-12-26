//go:build !unix

package store

import "sync"

var fallbackLock sync.Mutex

// withFileLock serializes read-modify-write updates in-process on non-Unix
// platforms.
func withFileLock(_ string, fn func() error) error {
	fallbackLock.Lock()
	defer fallbackLock.Unlock()
	return fn()
}
