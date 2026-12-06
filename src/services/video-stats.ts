export interface Quantiles {
  samples: number;
  p50_ms: number;
  p90_ms: number;
  p95_ms: number;
  p99_ms: number;
}
export interface PipelineStats {
  stages: Record<string, Quantiles>;
  drops: Record<string, number>;
  stalls: number;
  clockErrorUs: number | null;
  actualDisplayUs: number | null;
  traceDropped: number;
}
export interface InputStats {
  dispatchQueue: Quantiles;
  execution: Quantiles;
  acknowledgement: Quantiles;
  sentToExecute: Quantiles;
  clockErrorUs: number | null;
  failures: number;
}
export const stageNames: Record<string, string> = {
  capture: '采集',
  captureToEncode: '等待编码',
  encode: '编码',
  sendQueue: '发送排队',
  firstPacketSendWait: '首个到达包的发送等待',
  network: '网络传输估计',
  reassembly: '接收重组',
  decodeQueue: '等待解码',
  decode: '解码',
  displayWait: '等待显示',
  submit: '显示提交',
  receiveToSubmit: '接收到提交',
  captureToSubmit: '采集到提交',
};
