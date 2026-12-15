package apiv1

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"path/filepath"
	"strings"

	"github.com/danielgtaylor/huma/v2"
	"github.com/izerok/frigate-notify-plus/backup"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
	yml "gopkg.in/yaml.v3"
)

// State backup endpoints (v0.2.0 WS-D). Archives hold config.yml,
// switches.json, mute.json, stats.json and templates — never the
// HomeKit pairing, history, or the console password (see the backup
// package doc). Automatic snapshots are taken on config save and
// (debounced) on switch-store changes; restore always snapshots the
// current state first.

type BackupListOutput struct {
	Body struct {
		Backups   []backup.Info `json:"backups"`
		Retention int           `json:"retention"`
	}
}

func GetBackups(ctx context.Context, input *struct{}) (*BackupListOutput, error) {
	infos, err := backup.DefaultPaths().List()
	if err != nil {
		return nil, huma.NewError(500, "unable to list backups", err)
	}
	resp := &BackupListOutput{}
	resp.Body.Backups = infos
	resp.Body.Retention = backup.Retention
	return resp, nil
}

type BackupCreateOutput struct {
	Body struct {
		Status string      `json:"status"`
		Backup backup.Info `json:"backup"`
	}
}

func PostBackupCreate(ctx context.Context, input *struct{}) (*BackupCreateOutput, error) {
	info, err := backup.DefaultPaths().Create("manual")
	if err != nil {
		return nil, huma.NewError(500, "unable to create backup", err)
	}
	resp := &BackupCreateOutput{}
	resp.Body.Status = "ok"
	resp.Body.Backup = info
	return resp, nil
}

type BackupNameInput struct {
	Name string `path:"name" doc:"Backup file name"`
}

type BackupRestoreOutput struct {
	Body struct {
		Status string   `json:"status"`
		Files  []string `json:"files"`
	}
}

// restoreArchive validates and applies one archive, then reloads the
// runtime state from the restored files. The restored config is
// parsed and validated before anything on disk changes, so an archive
// carrying an invalid config is rejected untouched.
func restoreArchive(data []byte) ([]string, error) {
	paths := backup.DefaultPaths()
	manifest, contents, err := paths.Validate(data)
	if err != nil {
		return nil, err
	}
	if manifest.Redacted {
		return nil, fmt.Errorf("this is a redacted export (secrets stripped for sharing); it cannot be restored")
	}
	var restoredConfig *config.Config
	if raw, ok := contents["config.yml"]; ok {
		var parsed config.Config
		if err := yml.Unmarshal(raw, &parsed); err != nil {
			return nil, fmt.Errorf("backup config.yml does not parse: %w", err)
		}
		// Offline validation: the same check rehearsal runs, so a
		// rehearsal that says "restorable" is not contradicted by a
		// Frigate that happens to be down at restore time. The reload
		// after restore probes Frigate as usual.
		if errs := parsed.ValidateOffline(); len(errs) > 0 {
			return nil, fmt.Errorf("backup config.yml is invalid: %v", errs)
		}
		restoredConfig = &parsed
	}
	if _, err := paths.Restore(data); err != nil {
		return nil, err
	}
	// Reload runtime state from the restored files. Templates are read
	// from disk on every render, so they need no reload.
	controls.LoadSwitches()
	notifier.LoadMutes()
	if config.DataDir != "" {
		notifier.SetStatsFile(filepath.Join(config.DataDir, "stats.json"))
	}
	if HomeKitService != nil {
		if err := HomeKitService.Resync(); err != nil {
			log.Warn().Err(err).Msg("HomeKit resync after backup restore failed")
		}
	}
	if restoredConfig != nil {
		// skipSave: the restored config.yml is already on disk verbatim.
		// Synchronous so the restore response means the config is live.
		_ = reloadCfg(*restoredConfig, true, true)
	}
	files := make([]string, 0, len(manifest.Files))
	for _, f := range manifest.Files {
		files = append(files, f.Path)
	}
	return files, nil
}

func PostBackupRestore(ctx context.Context, input *BackupNameInput) (*BackupRestoreOutput, error) {
	data, err := backup.DefaultPaths().Read(input.Name)
	if err != nil {
		return nil, huma.NewError(404, "backup not found", err)
	}
	files, err := restoreArchive(data)
	if err != nil {
		return nil, huma.NewError(422, "restore failed", err)
	}
	resp := &BackupRestoreOutput{}
	resp.Body.Status = "ok"
	resp.Body.Files = files
	return resp, nil
}

type BackupDeleteOutput struct {
	Body struct {
		Status string `json:"status"`
	}
}

func DeleteBackup(ctx context.Context, input *BackupNameInput) (*BackupDeleteOutput, error) {
	if err := backup.DefaultPaths().Delete(input.Name); err != nil {
		return nil, huma.NewError(404, "backup not found", err)
	}
	resp := &BackupDeleteOutput{}
	resp.Body.Status = "ok"
	return resp, nil
}

type BackupRehearseOutput struct {
	Body struct {
		Status string                `json:"status"`
		Report backup.RehearseReport `json:"report"`
	}
}

// PostBackupRehearse dry-runs restoring a stored backup: integrity,
// offline config validation and a diff against current state. It
// changes nothing; the console shows the report before offering the
// actual restore.
func PostBackupRehearse(ctx context.Context, input *BackupNameInput) (*BackupRehearseOutput, error) {
	data, err := backup.DefaultPaths().Read(input.Name)
	if err != nil {
		return nil, huma.NewError(404, "backup not found", err)
	}
	resp := &BackupRehearseOutput{}
	resp.Body.Status = "ok"
	resp.Body.Report = backup.DefaultPaths().Rehearse(data)
	return resp, nil
}

// PostBackupRehearseUpload is the upload twin: multipart field "file"
// (or a raw zip body), rehearsed in memory and never written to disk.
func PostBackupRehearseUpload(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	data, err := readUploadedArchive(r)
	if err != nil || len(data) == 0 {
		writeJSON(w, http.StatusBadRequest, map[string]interface{}{"status": "error", "errors": []string{"no backup file received"}})
		return
	}
	writeJSON(w, http.StatusOK, map[string]interface{}{
		"status": "ok",
		"report": backup.DefaultPaths().Rehearse(data),
	})
}

func readUploadedArchive(r *http.Request) ([]byte, error) {
	if file, _, ferr := r.FormFile("file"); ferr == nil {
		defer file.Close()
		return io.ReadAll(io.LimitReader(file, 64<<20))
	}
	return io.ReadAll(io.LimitReader(r.Body, 64<<20))
}

// GetBackupDownload streams one archive (plain handler: huma has no
// file body type). With ?redacted=1 the config secrets are stripped
// first and the manifest is marked redacted, for sharing; such an
// export cannot be restored.
func GetBackupDownload(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	name := r.URL.Query().Get("name")
	paths := backup.DefaultPaths()
	data, err := paths.Read(name)
	if err != nil {
		http.Error(w, "backup not found", http.StatusNotFound)
		return
	}
	if r.URL.Query().Get("redacted") == "1" {
		redacted, _, err := paths.Redact(data)
		if err != nil {
			http.Error(w, "redacted export failed: "+err.Error(), http.StatusUnprocessableEntity)
			return
		}
		data = redacted
		name = strings.TrimSuffix(name, ".zip") + "-redacted.zip"
	}
	w.Header().Set("Content-Type", "application/zip")
	w.Header().Set("Content-Disposition", fmt.Sprintf("attachment; filename=%q", name))
	_, _ = w.Write(data)
}

// PostBackupImport restores an uploaded archive (multipart form field
// "file", or a raw zip body). Same validation and pre-restore
// snapshot as restoring a stored backup.
func PostBackupImport(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	data, err := readUploadedArchive(r)
	if err != nil || len(data) == 0 {
		writeJSON(w, http.StatusBadRequest, map[string]interface{}{"status": "error", "errors": []string{"no backup file received"}})
		return
	}
	files, err := restoreArchive(data)
	if err != nil {
		writeJSON(w, http.StatusUnprocessableEntity, map[string]interface{}{"status": "error", "errors": []string{err.Error()}})
		return
	}
	writeJSON(w, http.StatusOK, map[string]interface{}{"status": "ok", "files": files})
}
