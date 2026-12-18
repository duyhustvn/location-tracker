use std::time::Duration;

use anyhow::{Context, Result};
use rdkafka::ClientConfig;
use rdkafka::producer::{FutureProducer, FutureRecord};

use crate::config::AppConfig;
use crate::models::LocationEvent;

#[derive(Clone)]
pub struct KafkaLocationProducer {
    producer: FutureProducer,
    topic: String,
}

impl KafkaLocationProducer {
    pub fn new(config: &AppConfig) -> Result<Self> {
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", &config.kafka_brokers)
            .set("message.timeout.ms", "5000")
            .set("compression.type", "lz4")
            .set("linger.ms", "10")
            .set("batch.size", "65536")
            .set("acks", "1")
            .create()
            .context("Failed to create Kafka FutureProducer")?;

        Ok(Self {
            producer,
            topic: config.kafka_topic.clone(),
        })
    }

    /// Publishes a batch of LocationEvents keyed by device_id for per-device partition ordering.
    pub async fn send_events(&self, events: &[LocationEvent]) -> Result<()> {
        let mut futures = Vec::with_capacity(events.len());
        for ev in events {
            let payload = serde_json::to_vec(ev)?;
            let key = ev.device_id.clone();
            let topic = self.topic.clone();
            let producer = self.producer.clone();

            futures.push(async move {
                let record = FutureRecord::to(&topic).key(&key).payload(&payload);
                producer
                    .send(record, Duration::from_secs(5))
                    .await
                    .map_err(|(err, _)| anyhow::anyhow!("Kafka produce error: {err}"))?;
                Ok::<(), anyhow::Error>(())
            });
        }

        for fut in futures {
            fut.await?;
        }
        Ok(())
    }

    pub fn ping(&self) -> Result<()> {
        use rdkafka::producer::Producer;
        self.producer
            .client()
            .fetch_metadata(Some(&self.topic), Duration::from_secs(3))
            .context("Kafka metadata ping failed")?;
        Ok(())
    }
}
