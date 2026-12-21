use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use rdkafka::ClientConfig;
use rdkafka::Message;
use rdkafka::consumer::{CommitMode, Consumer, StreamConsumer};
use tokio::sync::watch;
use tracing::{error, info, warn};

use crate::config::AppConfig;
use crate::models::LocationEvent;
use crate::storage::{LocationRepository, MetadataRepository, redis::RedisStore};

pub struct KafkaBatchWorker {
    consumer: StreamConsumer,
    location_repo: Arc<dyn LocationRepository>,
    metadata_repo: Arc<dyn MetadataRepository>,
    redis: RedisStore,
    batch_max_size: usize,
    flush_interval: Duration,
}

impl KafkaBatchWorker {
    pub fn new(
        config: &AppConfig,
        location_repo: Arc<dyn LocationRepository>,
        metadata_repo: Arc<dyn MetadataRepository>,
        redis: RedisStore,
    ) -> Result<Self> {
        let consumer: StreamConsumer = ClientConfig::new()
            .set("bootstrap.servers", &config.kafka_brokers)
            .set("group.id", &config.kafka_group_id)
            .set("enable.auto.commit", "false")
            .set("auto.offset.reset", "earliest")
            .set("session.timeout.ms", "15000")
            .set("fetch.min.bytes", "1")
            .set("fetch.wait.max.ms", "100")
            .create()
            .context("Failed to create Kafka StreamConsumer")?;

        consumer
            .subscribe(&[config.kafka_topic.as_str()])
            .context("Failed to subscribe to Kafka topic")?;

        Ok(Self {
            consumer,
            location_repo,
            metadata_repo,
            redis,
            batch_max_size: config.batch_max_size.max(1),
            flush_interval: Duration::from_millis(config.batch_flush_interval_ms.max(100)),
        })
    }

    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        info!(
            batch_max_size = self.batch_max_size,
            flush_interval_ms = self.flush_interval.as_millis(),
            "Kafka batch flusher worker started"
        );

        let mut buffer: Vec<LocationEvent> = Vec::with_capacity(self.batch_max_size);
        let mut ticker = tokio::time::interval(self.flush_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        info!("Shutdown signal received; flushing {} buffered events", buffer.len());
                        if !buffer.is_empty() {
                            self.flush_batch(&mut buffer).await;
                        }
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if !buffer.is_empty() {
                        self.flush_batch(&mut buffer).await;
                    }
                }
                msg_res = self.consumer.recv() => {
                    match msg_res {
                        Ok(msg) => {
                            if let Some(payload) = msg.payload() {
                                match serde_json::from_slice::<LocationEvent>(payload) {
                                    Ok(ev) => {
                                        buffer.push(ev);
                                        if buffer.len() >= self.batch_max_size {
                                            self.flush_batch(&mut buffer).await;
                                        }
                                    }
                                    Err(err) => {
                                        warn!("Skipping malformed Kafka payload: {err}");
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            error!("Kafka consumer receive error: {err}");
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                    }
                }
            }
        }
        info!("Kafka batch flusher worker stopped");
    }

    async fn flush_batch(&self, buffer: &mut Vec<LocationEvent>) {
        let count = buffer.len();
        if count == 0 {
            return;
        }

        // 1. Bulk insert into ClickHouse (primary durable history store)
        if let Err(err) = self.location_repo.insert_batch(buffer).await {
            error!(
                count,
                "ClickHouse bulk insert failed; retaining batch for retry: {err:#}"
            );
            // Back off briefly before next flush tick retries (offsets remain uncommitted!)
            tokio::time::sleep(Duration::from_secs(1)).await;
            return;
        }

        // 2. Update Redis hot state & Metadata DB (Postgres or MongoDB) in parallel
        let (redis_res, meta_res) = tokio::join!(
            self.redis.update_device_states_batch(buffer),
            self.metadata_repo.batch_upsert_devices(buffer)
        );

        if let Err(err) = redis_res {
            warn!("Redis hot state batch update failed (non-fatal): {err:#}");
        }
        if let Err(err) = meta_res {
            warn!(
                backend = self.metadata_repo.backend_name(),
                "Metadata DB device batch upsert failed (non-fatal): {err:#}"
            );
        }

        // 3. Commit Kafka offsets ONLY AFTER ClickHouse durable write succeeded
        if let Err(err) = self.consumer.commit_consumer_state(CommitMode::Async) {
            error!("Kafka offset commit error: {err}");
        } else {
            info!(
                count,
                metadata_db = self.metadata_repo.backend_name(),
                "Flushed location batch to ClickHouse + Redis + Metadata DB"
            );
        }

        buffer.clear();
    }
}
