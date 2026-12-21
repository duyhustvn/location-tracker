IMAGE_NAME   ?= location-tracker-server
IMAGE_TAG    ?= latest
FULL_IMAGE   := $(IMAGE_NAME):$(IMAGE_TAG)
PLATFORM     ?= linux/amd64
DIST_DIR     ?= dist
TAR_FILE     := $(DIST_DIR)/$(IMAGE_NAME)-$(IMAGE_TAG).tar.gz
ALL_TAR_FILE := $(DIST_DIR)/location-stack-all.tar.gz

# Override when running copy / deploy:
#   make copy REMOTE=root@1.2.3.4
#   make deploy REMOTE=root@1.2.3.4 REMOTE_DIR=/opt/location-tracker
REMOTE       ?= user@YOUR_PUBLIC_IP
REMOTE_DIR   ?= /opt/location-tracker
PUBLIC_IP    ?=

.DEFAULT_GOAL := help

.PHONY: help docker-build docker-save docker-save-all copy deploy certs apk apk-release clean-dist

help:
	@echo "Location Tracker — Makefile"
	@echo ""
	@echo "Docker build & export (build locally, deploy via .tar.gz):"
	@echo "  make docker-build                  Build Docker image ($(FULL_IMAGE)) locally"
	@echo "  make docker-save                   Build & export $(FULL_IMAGE) -> $(TAR_FILE)"
	@echo "  make docker-save-all               Export ALL 5 images (server+kafka+ch+postgis+redis) -> $(ALL_TAR_FILE)"
	@echo "  make copy REMOTE=user@IP           Copy .tar.gz + docker-compose.yml + migrations/scripts to server"
	@echo "  make deploy REMOTE=user@IP         Build -> export .tar.gz -> copy -> docker load -> compose up --no-build"
	@echo ""
	@echo "Helpers:"
	@echo "  make tiles-vn                      Extract self-hosted Vietnam PMTiles (~150MB) -> server/tiles/vietnam.pmtiles"
	@echo "  make certs PUBLIC_IP=1.2.3.4       Generate Private Root CA + IP-SAN server certs"
	@echo "  make migrate-pg-to-mongo           Migrate devices & geocode_cache from PostgreSQL -> MongoDB"
	@echo "  make migrate-mongo-to-pg           Migrate devices & geocode_cache from MongoDB -> PostgreSQL"
	@echo "  make apk                           Build Android debug APK"
	@echo "  make apk-release                   Build Android release APK"
	@echo "  make clean-dist                    Remove $(DIST_DIR)/"

docker-build:
	@echo "==> Building $(FULL_IMAGE) for $(PLATFORM)..."
	docker build --platform $(PLATFORM) -t $(FULL_IMAGE) ./server

docker-save: docker-build
	@mkdir -p $(DIST_DIR)
	@echo "==> Saving $(FULL_IMAGE) to $(TAR_FILE)..."
	docker save $(FULL_IMAGE) | gzip -c > $(TAR_FILE)
	@ls -lh $(TAR_FILE)

docker-save-all: docker-build
	@mkdir -p $(DIST_DIR)
	@echo "==> Pulling/verifying infra images & saving full stack to $(ALL_TAR_FILE)..."
	docker compose pull kafka clickhouse postgres redis
	docker save $(FULL_IMAGE) \
		apache/kafka:3.9.0 \
		clickhouse/clickhouse-server:24.8-alpine \
		postgis/postgis:16-3.4-alpine \
		redis:7-alpine | gzip -c > $(ALL_TAR_FILE)
	@ls -lh $(ALL_TAR_FILE)

copy:
	@if [ "$(REMOTE)" = "user@YOUR_PUBLIC_IP" ]; then \
		echo "ERROR: Pass REMOTE=user@<PUBLIC_IP> (e.g. make copy REMOTE=root@203.0.113.10)"; \
		exit 1; \
	fi
	@if [ ! -f "$(TAR_FILE)" ]; then \
		echo "ERROR: $(TAR_FILE) not found. Run 'make docker-save' first."; \
		exit 1; \
	fi
	@echo "==> Preparing remote directory $(REMOTE):$(REMOTE_DIR)..."
	ssh $(REMOTE) "mkdir -p $(REMOTE_DIR)/server/certs $(REMOTE_DIR)/server/tiles $(REMOTE_DIR)/dist"
	@echo "==> Copying $(TAR_FILE), docker-compose.yml, migrations, scripts, .env.example..."
	scp $(TAR_FILE) $(REMOTE):$(REMOTE_DIR)/$(DIST_DIR)/
	scp docker-compose.yml $(REMOTE):$(REMOTE_DIR)/
	scp -r server/migrations server/scripts server/.env.example $(REMOTE):$(REMOTE_DIR)/server/
	@echo "==> Copy complete! Next steps on $(REMOTE):"
	@echo "    cd $(REMOTE_DIR)"
	@echo "    docker load -i $(TAR_FILE)"
	@echo "    cd server && ./scripts/gen_certs.sh <PUBLIC_IP> && cp -n .env.example .env && nano .env"
	@echo "    cd $(REMOTE_DIR) && docker compose up -d --no-build"

deploy: docker-save copy
	@echo "==> Loading image and starting stack on $(REMOTE)..."
	ssh $(REMOTE) "\
		set -e; \
		cd $(REMOTE_DIR); \
		docker load -i $(TAR_FILE); \
		if [ ! -f server/.env ]; then \
			cp server/.env.example server/.env; \
			echo 'NOTE: Created server/.env from .env.example — update tokens & passwords!'; \
		fi; \
		if [ ! -f server/certs/server.pem ]; then \
			echo 'ERROR: Missing server/certs/server.pem! Run ./server/scripts/gen_certs.sh <PUBLIC_IP> on server first.'; \
			exit 1; \
		fi; \
		docker compose up -d --no-build; \
		docker compose ps"

tiles-vn:
	./server/scripts/download_vietnam_pmtiles.sh

certs:
	./server/scripts/gen_certs.sh $(PUBLIC_IP)

migrate-pg-to-mongo:
	cd server && cargo run -- --migrate pg-to-mongo

migrate-mongo-to-pg:
	cd server && cargo run -- --migrate mongo-to-pg

apk:
	cd mobile_app && flutter build apk --debug
	@ls -lh mobile_app/build/app/outputs/flutter-apk/app-debug.apk

apk-release:
	cd mobile_app && flutter build apk --release
	@ls -lh mobile_app/build/app/outputs/flutter-apk/app-release.apk

clean-dist:
	rm -rf $(DIST_DIR)
