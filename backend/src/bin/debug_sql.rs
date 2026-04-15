use jitro_market_data_backend::api::scanner::*;

fn main() {
    let seq = PatternSequence {
        stages: vec![
            PatternStage {
                label: "Context".to_string(),
                max_wait_min: 15,
                conditions: vec![PatternCondition {
                    metric: ConditionMetric::AvgSpread1m,
                    op: ConditionOp::Lte,
                    rhs: ConditionRhs::Constant(3.4),
                    logic: ConditionLogic::And,
                }],
            },
            PatternStage {
                label: "Entry Action".to_string(),
                max_wait_min: 10,
                conditions: vec![PatternCondition {
                    metric: ConditionMetric::SpreadBps,
                    op: ConditionOp::Lt,
                    rhs: ConditionRhs::Scaled { factor: 0.65, metric: ConditionMetric::AvgSpread1m },
                    logic: ConditionLogic::And,
                }],
            },
            PatternStage {
                label: "Exit Signal".to_string(),
                max_wait_min: 60,
                conditions: vec![PatternCondition {
                    metric: ConditionMetric::SpreadBps,
                    op: ConditionOp::Gt,
                    rhs: ConditionRhs::Scaled { factor: 1.2, metric: ConditionMetric::AvgSpread1m },
                    logic: ConditionLogic::And,
                }],
            },
        ],
    };

    // Simulate column discovery
    let cols = vec![
        "ticker".to_string(), "time".to_string(), "spread_bps".to_string(), 
        "mid_price".to_string(), "pressure_score".to_string(), "ofi".to_string()
    ];

    // Note: I need to access the private generate_sequence_sql or replicate it.
    // Since I can't easily run it here, I will just print the pattern to help me reconstruct.
    println!("Dumping pattern for manual reconstruction...");
}
